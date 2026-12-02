//! Permission presets, the approval gate, and the escalation pairing.
//!
//! Port of the oracle's `@deepseek-ai/dsh-permission-presets` preset table and
//! the tool-pipeline half of `@deepseek-ai/dsh-user-approval`: a named preset
//! bundles one sandbox mode with one approval policy, and an `Ask` pre-dispatch
//! decision is resolved through [`dsh_interaction::ApprovalService`] instead of
//! being refused outright.
//!
//! # One-shot grants only
//!
//! The oracle's tool-approval vocabulary is `allowed-once` / `rejected` /
//! `cancelled` / `unavailable`; it has no `allow-always`, remembered rule,
//! revocation, or grant store (`dsh-user-approval` README, "Known Limitations").
//! A grant therefore applies to exactly the request that produced it. The
//! generic client approval card's "Always allow" belongs to application consent
//! and is owned by its caller, not to tool approvals. No session-scoped grant
//! map exists here because the oracle has no such concept to port.
//!
//! # Placement of the escalation pairing
//!
//! The oracle keeps the escalation vocabulary in `@deepseek-ai/dsh-sandbox`.
//! This port owns the approval side of that pair (the argument pairing, the ask
//! choreography, and its denial texts) in [`escalation`] because the sandbox
//! crate has no approval consumer yet; W5.3 wires confinement itself.

#![forbid(unsafe_code)]

mod escalation;

pub use escalation::{
    ESCALATION_TARGETS, EscalationApproval, EscalationRequest, SANDBOX_ESCALATION_CANCELLED,
    SANDBOX_ESCALATION_INVALID_ARGUMENT, SANDBOX_ESCALATION_REJECTED,
    SANDBOX_ESCALATION_UNAVAILABLE, SandboxEscalationError, approve_escalation,
    escalation_display_reason, escalation_hint_marker, sandbox_denial_marker,
    sandbox_permissions_description, validate_escalation_args, wider_modes,
};

use dsh_interaction::{
    ApprovalConfig, ApprovalOutcome, ApprovalPolicy, ApprovalRequest, ApprovalService,
};
use dsh_session::SessionHandle;
use dsh_tools::{
    ApprovalAnswer, ApprovalFailure, ApprovalGate, GuardDenial, PreDecision, PreToolPolicy,
    ToolCall, ToolContext, ToolGuard,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// Filesystem/process permission preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionMode {
    /// Reads only; mutating tools are denied.
    ReadOnly,
    /// Workspace writes and local commands.
    WorkspaceWrite,
    /// Unrestricted local access.
    DangerFullAccess,
}

impl PermissionMode {
    /// Parse `DSH_PERMISSION_MODE` or a preset name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read-only" | "readonly" => Some(Self::ReadOnly),
            "workspace-write" | "workspace_write" => Some(Self::WorkspaceWrite),
            "danger-full-access" | "danger_full_access" | "danger" => Some(Self::DangerFullAccess),
            _ => None,
        }
    }

    /// Read the headless default from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        std::env::var("DSH_PERMISSION_MODE")
            .ok()
            .and_then(|value| Self::parse(&value))
            .unwrap_or(Self::WorkspaceWrite)
    }

    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }

    /// The file-effect rule this mode enforces.
    ///
    /// Network and process visibility are outside the sandbox-mode vocabulary
    /// in the oracle (`SandboxMode`), so no mode carries a network rule.
    #[must_use]
    pub fn file_effects(self) -> FileEffects {
        match self {
            Self::ReadOnly => FileEffects::RequiredSinksOnly,
            Self::WorkspaceWrite => FileEffects::WorkspaceAndExtraRoots,
            Self::DangerFullAccess => FileEffects::Unconfined,
        }
    }
}

/// The filesystem rule one sandbox mode carries.
///
/// The oracle's process-confinement vocabulary covers file effects only: a mode
/// permits required sinks (`/dev/null`), also the workspace and explicit extra
/// roots, or no confinement at all. Network and process visibility are outside
/// this vocabulary, so a preset never changes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileEffects {
    /// Only required sinks such as `/dev/null`; no workspace writes.
    RequiredSinksOnly,
    /// Required sinks plus the workspace root and explicit extra roots.
    WorkspaceAndExtraRoots,
    /// No confinement: the host filesystem is fully available.
    Unconfined,
}

impl FileEffects {
    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequiredSinksOnly => "required-sinks-only",
            Self::WorkspaceAndExtraRoots => "workspace-and-extra-roots",
            Self::Unconfined => "unconfined",
        }
    }
}

/// One named preset: a bundled sandbox mode with an approval policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermissionPreset {
    /// Stable selection name, as `--permission-mode` and `permission/preset` use it.
    pub name: &'static str,
    /// Sandbox mode the preset selects.
    pub mode: PermissionMode,
    /// Approval policy the preset selects.
    pub approval: ApprovalPolicy,
}

impl PermissionPreset {
    /// Resolve one shipped preset by its exact selection name.
    #[must_use]
    pub fn parse(name: &str) -> Option<&'static Self> {
        SHIPPED_PRESETS.iter().find(|preset| preset.name == name)
    }

    /// The file-effect rule this preset's sandbox mode enforces.
    #[must_use]
    pub fn file_effects(self) -> FileEffects {
        self.mode.file_effects()
    }

    /// The approval policy this preset bundles.
    #[must_use]
    pub fn approval_policy(self) -> ApprovalPolicy {
        self.approval
    }
}

/// The preset matrix the base bundle ships, in table order.
///
/// `packages/bundle/base/cordis.patch.yml` bundles `read-only` + `ask`,
/// `workspace-write` + `ask`, and `danger-full-access` + `never`.
pub const SHIPPED_PRESETS: [PermissionPreset; 3] = [
    PermissionPreset {
        name: "read-only",
        mode: PermissionMode::ReadOnly,
        approval: ApprovalPolicy::Ask,
    },
    PermissionPreset {
        name: "workspace-write",
        mode: PermissionMode::WorkspaceWrite,
        approval: ApprovalPolicy::Ask,
    },
    PermissionPreset {
        name: "danger-full-access",
        mode: PermissionMode::DangerFullAccess,
        approval: ApprovalPolicy::Never,
    },
];

/// The preset a fresh session pins when the deployment names none.
pub const DEFAULT_PRESET: &str = "workspace-write";

/// The preset selected when no flag or environment value names one.
#[must_use]
pub fn default_preset() -> &'static PermissionPreset {
    PermissionPreset::parse(DEFAULT_PRESET).expect("the shipped default preset exists")
}

/// Append the preset selection and its two knob facts to one session.
///
/// Mirrors the oracle's fresh-session pinning and `permissionPresets.set`: the
/// log-only `permission/preset` selection first, then each canonical knob event.
/// `approval` is the effective policy, because an explicit `--approval-policy`
/// overrides the preset's bundled value.
///
/// # Errors
///
/// The diagnostic of the first event the session refuses to append.
pub fn record_preset_selection(
    session: &SessionHandle,
    preset: PermissionPreset,
    approval: ApprovalPolicy,
) -> Result<(), String> {
    let events = [
        ("permission/preset", json!({"preset": preset.name})),
        ("sandbox/mode", json!({"mode": preset.mode.as_str()})),
        ("approval/policy", json!({"policy": approval.as_str()})),
    ];
    for (event_type, data) in events {
        session
            .append(event_type, data, None, Vec::new())
            .map_err(|error| format!("{event_type}: {error}"))?;
    }
    Ok(())
}

const MUTATING_TOOLS: &[&str] = &["write", "edit", "apply_patch", "bash", "pwsh"];

/// One resolved permission policy.
#[derive(Clone, Debug)]
pub struct PermissionPolicy {
    /// Active mode.
    pub mode: PermissionMode,
    /// Tools explicitly denied.
    pub denied_tools: HashSet<String>,
    /// Additional writable roots for sandbox/fs services.
    pub additional_writable_roots: Vec<std::path::PathBuf>,
}

impl PermissionPolicy {
    /// Build a policy for `mode`.
    #[must_use]
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            denied_tools: HashSet::new(),
            additional_writable_roots: Vec::new(),
        }
    }

    /// Build a policy for one named preset.
    #[must_use]
    pub fn from_preset(preset: PermissionPreset) -> Self {
        Self::new(preset.mode)
    }

    /// Deny one tool by name.
    pub fn deny(&mut self, name: impl Into<String>) {
        self.denied_tools.insert(name.into());
    }

    /// Add one writable root.
    pub fn allow_root(&mut self, root: impl Into<std::path::PathBuf>) {
        self.additional_writable_roots.push(root.into());
    }

    /// Whether `name` may run under this policy.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        if self.denied_tools.contains(name) {
            return false;
        }
        if self.mode == PermissionMode::ReadOnly && MUTATING_TOOLS.contains(&name) {
            return false;
        }
        true
    }
}

/// Pipeline guard backed by a permission policy.
#[derive(Clone, Debug)]
pub struct PermissionGuard {
    policy: PermissionPolicy,
}

impl PermissionGuard {
    /// Build a guard.
    #[must_use]
    pub fn new(policy: PermissionPolicy) -> Self {
        Self { policy }
    }

    /// Current policy.
    #[must_use]
    pub fn policy(&self) -> &PermissionPolicy {
        &self.policy
    }
}

impl PreToolPolicy for PermissionGuard {
    fn decide(&self, call: &ToolCall) -> PreDecision {
        if self.policy.allows(&call.name) {
            PreDecision::Allow
        } else {
            PreDecision::Deny {
                reason: format!(
                    "tool \"{}\" is denied under {} mode",
                    call.name,
                    self.policy.mode.as_str()
                ),
                code: Some("PERMISSION_DENIED".to_owned()),
            }
        }
    }
}

impl ToolGuard for PermissionGuard {
    fn check(&self, call: &ToolCall) -> Option<GuardDenial> {
        if self.policy.allows(&call.name) {
            None
        } else {
            Some(GuardDenial {
                reason: format!(
                    "tool \"{}\" is denied under {} mode",
                    call.name,
                    self.policy.mode.as_str()
                ),
                code: Some("PERMISSION_DENIED".to_owned()),
            })
        }
    }
}

/// The tool pipeline's approval gate over the host's [`ApprovalService`].
///
/// The oracle resolves an `ask` through `ctx.approval`, whose one-shot outcomes
/// map onto [`ApprovalAnswer`] one to one. A seam failure (an ask outside an
/// open turn, or an audit append that cannot commit) is returned as a coded
/// [`ApprovalFailure`]; the pipeline records it as the call's structured error
/// rather than running the tool unlogged.
#[derive(Clone, Debug)]
pub struct ServiceApprovalGate {
    service: Arc<ApprovalService>,
}

impl ServiceApprovalGate {
    /// Build the gate over one approval service.
    #[must_use]
    pub fn new(service: Arc<ApprovalService>) -> Self {
        Self { service }
    }

    /// The wrapped service.
    #[must_use]
    pub fn service(&self) -> &Arc<ApprovalService> {
        &self.service
    }

    /// The configured default policy.
    #[must_use]
    pub fn config(&self) -> &ApprovalConfig {
        self.service.config()
    }
}

#[async_trait::async_trait]
impl ApprovalGate for ServiceApprovalGate {
    async fn decide(
        &self,
        call: &ToolCall,
        context: &ToolContext,
        reason: Option<&str>,
        display_reason: Option<&Value>,
    ) -> Result<ApprovalAnswer, ApprovalFailure> {
        let Some(session) = &context.session else {
            return Ok(ApprovalAnswer::Unavailable);
        };
        let mut request = ApprovalRequest::new(session.clone(), call.name.clone())
            .with_call_id(call.call_id.clone())
            .with_signal(context.signal.clone());
        if let Some(reason) = reason {
            request = request.with_reason(reason.to_owned());
        }
        if let Some(display_reason) = display_reason {
            request = request.with_display_reason(display_reason.clone());
        }
        match self.service.request(request).await {
            Ok(ApprovalOutcome::AllowedOnce) => Ok(ApprovalAnswer::AllowedOnce),
            Ok(ApprovalOutcome::Rejected) => Ok(ApprovalAnswer::Rejected),
            Ok(ApprovalOutcome::Cancelled) => Ok(ApprovalAnswer::Cancelled),
            Ok(ApprovalOutcome::Unavailable) => Ok(ApprovalAnswer::Unavailable),
            Err(error) => Err(ApprovalFailure::new(error.code, error.message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_interaction::{ApprovalChannel, ApprovalFailure as ChannelFailure};
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_tools::{
        APPROVAL_REJECTED, APPROVAL_UNAVAILABLE, Tool, ToolError, ToolExecutionResult, ToolOutput,
        ToolPipeline, ToolRegistry, object_schema,
    };
    use dsh_types::SessionId;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn session() -> SessionHandle {
        SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("permission-session"),
            1,
        )))
    }

    fn open_turn(session: &SessionHandle) {
        session
            .append("turn/start", json!({"turn": 1}), None, Vec::new())
            .expect("turn start");
    }

    fn call(name: &str) -> ToolCall {
        ToolCall::new("c1", name, json!({}))
    }

    fn context(session: &SessionHandle) -> ToolContext {
        let mut context = ToolContext::new("c1", std::env::temp_dir());
        context.session_id = Some("permission-session".to_owned());
        context.agent_id = Some("permission-agent".to_owned());
        context.session = Some(session.clone());
        context
    }

    fn gate(service: ApprovalService) -> Arc<ServiceApprovalGate> {
        Arc::new(ServiceApprovalGate::new(Arc::new(service)))
    }

    fn events(session: &SessionHandle) -> Vec<(String, Value)> {
        session
            .snapshot()
            .events
            .into_iter()
            .map(|event| (event.event_type, event.data))
            .collect()
    }

    fn ran(session: &SessionHandle) -> bool {
        session
            .snapshot()
            .events
            .iter()
            .any(|event| event.event_type == "probe/ran")
    }

    /// A tool whose body records dispatch in the session log.
    struct Probe;

    #[async_trait::async_trait]
    impl Tool for Probe {
        fn name(&self) -> &str {
            "probe"
        }

        fn description(&self) -> &str {
            "Probe"
        }

        fn parameters(&self) -> Value {
            object_schema(&[], &[])
        }

        fn output_schema(&self) -> Value {
            object_schema(&[], &[])
        }

        async fn execute(
            &self,
            _arguments: &Value,
            context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            if let Some(session) = &context.session {
                session
                    .append("probe/ran", json!({}), None, Vec::new())
                    .expect("probe ran");
            }
            Ok(ToolOutput::new(json!({}), Vec::new()))
        }
    }

    struct Ask;

    impl PreToolPolicy for Ask {
        fn decide(&self, _call: &ToolCall) -> PreDecision {
            PreDecision::Ask {
                reason: Some("needs approval".to_owned()),
                display_reason: Some(json!({"en": "Allow it?"})),
            }
        }
    }

    struct Canned {
        outcome: ApprovalOutcome,
        calls: AtomicUsize,
        requests: std::sync::Mutex<Vec<ApprovalRequest>>,
    }

    impl Canned {
        fn answering(outcome: ApprovalOutcome) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                calls: AtomicUsize::new(0),
                requests: std::sync::Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait::async_trait]
    impl ApprovalChannel for Canned {
        async fn decide(
            &self,
            request: &ApprovalRequest,
        ) -> Result<ApprovalOutcome, ChannelFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.requests
                .lock()
                .expect("requests")
                .push(request.clone());
            Ok(self.outcome)
        }
    }

    fn pipeline(gate: Arc<ServiceApprovalGate>) -> ToolPipeline {
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask));
        pipeline.approval = Some(gate);
        pipeline
    }

    async fn execute(pipeline: &ToolPipeline, context: &ToolContext) -> ToolExecutionResult {
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(Probe)).expect("register");
        registry.execute(call("probe"), context, pipeline).await
    }

    fn failure_of(result: ToolExecutionResult) -> dsh_tools::ToolFailure {
        match result {
            ToolExecutionResult::Failure(failure) => failure,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn the_preset_matrix_matches_the_base_bundle() {
        assert_eq!(DEFAULT_PRESET, "workspace-write");
        assert_eq!(
            default_preset(),
            PermissionPreset::parse("workspace-write").expect("default")
        );
        let matrix: Vec<(&str, PermissionMode, ApprovalPolicy, FileEffects)> = SHIPPED_PRESETS
            .iter()
            .map(|preset| {
                (
                    preset.name,
                    preset.mode,
                    preset.approval,
                    preset.file_effects(),
                )
            })
            .collect();
        assert_eq!(
            matrix,
            vec![
                (
                    "read-only",
                    PermissionMode::ReadOnly,
                    ApprovalPolicy::Ask,
                    FileEffects::RequiredSinksOnly
                ),
                (
                    "workspace-write",
                    PermissionMode::WorkspaceWrite,
                    ApprovalPolicy::Ask,
                    FileEffects::WorkspaceAndExtraRoots
                ),
                (
                    "danger-full-access",
                    PermissionMode::DangerFullAccess,
                    ApprovalPolicy::Never,
                    FileEffects::Unconfined
                ),
            ]
        );
        assert!(PermissionPreset::parse("custom").is_none());
        assert_eq!(FileEffects::Unconfined.as_str(), "unconfined");
        assert_eq!(
            PermissionMode::parse("read-only"),
            Some(PermissionMode::ReadOnly)
        );
    }

    #[test]
    fn each_preset_enforces_its_allow_deny_matrix() {
        let read_only = PermissionGuard::new(PermissionPolicy::from_preset(
            *PermissionPreset::parse("read-only").expect("read-only"),
        ));
        for allowed in ["read", "glob", "grep", "todo_write"] {
            assert!(
                matches!(read_only.decide(&call(allowed)), PreDecision::Allow),
                "{allowed}"
            );
        }
        for denied in MUTATING_TOOLS {
            assert_eq!(
                read_only.decide(&call(denied)),
                PreDecision::Deny {
                    reason: format!("tool \"{denied}\" is denied under read-only mode"),
                    code: Some("PERMISSION_DENIED".to_owned()),
                }
            );
        }
        for name in ["workspace-write", "danger-full-access"] {
            let preset = PermissionPreset::parse(name).expect(name);
            let guard = PermissionGuard::new(PermissionPolicy::from_preset(*preset));
            for tool in MUTATING_TOOLS {
                assert!(
                    matches!(guard.decide(&call(tool)), PreDecision::Allow),
                    "{name}/{tool}"
                );
            }
        }
    }

    #[test]
    fn explicit_denies_win_under_full_access() {
        let mut policy = PermissionPolicy::new(PermissionMode::DangerFullAccess);
        policy.deny("bash");
        let guard = PermissionGuard::new(policy);
        assert!(guard.check(&call("bash")).is_some());
        assert!(guard.check(&call("write")).is_none());
    }

    #[test]
    fn preset_selection_writes_three_log_only_events() {
        let session = session();
        record_preset_selection(
            &session,
            *PermissionPreset::parse("workspace-write").expect("preset"),
            ApprovalPolicy::Ask,
        )
        .expect("record");
        assert_eq!(
            events(&session),
            vec![
                (
                    "permission/preset".to_owned(),
                    json!({"preset": "workspace-write"})
                ),
                (
                    "sandbox/mode".to_owned(),
                    json!({"mode": "workspace-write"})
                ),
                ("approval/policy".to_owned(), json!({"policy": "ask"})),
            ]
        );
        assert!(
            session
                .snapshot()
                .events
                .iter()
                .all(|event| event.surface_op.is_none())
        );
        assert!(session.derive_messages().is_empty());
    }

    #[test]
    fn an_explicit_approval_policy_overrides_the_presets_bundle() {
        let session = session();
        record_preset_selection(
            &session,
            *PermissionPreset::parse("danger-full-access").expect("preset"),
            ApprovalPolicy::Ask,
        )
        .expect("record");
        assert_eq!(session.snapshot().events[2].data, json!({"policy": "ask"}));
    }

    #[tokio::test]
    async fn the_gate_records_the_audit_pair_and_fails_closed_without_a_channel() {
        let session = session();
        open_turn(&session);
        let pipeline = pipeline(gate(ApprovalService::new()));
        let failure = failure_of(execute(&pipeline, &context(&session)).await);
        assert_eq!(failure.error.code, APPROVAL_UNAVAILABLE);
        assert_eq!(
            failure.error.message,
            "tool \"probe\" requires approval, but no approval channel is available"
        );
        assert!(!ran(&session));
        let recorded = events(&session);
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[1].0, "approval/asked");
        assert_eq!(
            recorded[1].1,
            json!({
                "id": recorded[1].1["id"],
                "toolName": "probe",
                "callId": "c1",
                "reason": "needs approval",
            })
        );
        assert_eq!(
            recorded[2],
            (
                "approval/decided".to_owned(),
                json!({"id": recorded[1].1["id"], "outcome": "unavailable"})
            )
        );
    }

    #[tokio::test]
    async fn the_never_policy_rejects_without_dispatching_the_answerer() {
        let session = session();
        open_turn(&session);
        let channel = Canned::answering(ApprovalOutcome::AllowedOnce);
        let service = ApprovalService::with_channel(ApprovalConfig::default(), channel.clone());
        ApprovalService::set_approval_policy(&session, ApprovalPolicy::Never).expect("policy");
        let pipeline = pipeline(gate(service));
        let failure = failure_of(execute(&pipeline, &context(&session)).await);
        assert_eq!(failure.error.code, APPROVAL_REJECTED);
        assert_eq!(failure.error.message, "the user rejected tool \"probe\"");
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
        assert!(!ran(&session));
        let recorded = events(&session);
        assert_eq!(
            recorded.last().expect("decided"),
            &(
                "approval/decided".to_owned(),
                json!({"id": recorded[recorded.len() - 1].1["id"], "outcome": "rejected"})
            )
        );
    }

    #[tokio::test]
    async fn an_allowing_answerer_runs_the_tool_and_audits_the_ask() {
        let session = session();
        open_turn(&session);
        let channel = Canned::answering(ApprovalOutcome::AllowedOnce);
        let service = ApprovalService::with_channel(ApprovalConfig::default(), channel.clone());
        let pipeline = pipeline(gate(service));
        let result = execute(&pipeline, &context(&session)).await;
        assert!(
            matches!(result, ToolExecutionResult::Success(_)),
            "{result:?}"
        );
        assert!(ran(&session));
        assert_eq!(channel.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            channel.requests.lock().expect("requests")[0].display_reason,
            Some(json!({"en": "Allow it?"}))
        );
        let recorded = events(&session);
        assert_eq!(recorded[1].0, "approval/asked");
        assert_eq!(recorded[1].1["toolName"], "probe");
        assert_eq!(recorded[1].1["callId"], "c1");
        assert_eq!(recorded[1].1["reason"], "needs approval");
        // Localized presentation copy is never part of the audit record.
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
    async fn a_rejecting_answerer_denies_with_the_oracle_text() {
        let session = session();
        open_turn(&session);
        let channel = Canned::answering(ApprovalOutcome::Rejected);
        let service = ApprovalService::with_channel(ApprovalConfig::default(), channel);
        let failure = failure_of(execute(&pipeline(gate(service)), &context(&session)).await);
        assert_eq!(failure.error.code, APPROVAL_REJECTED);
        assert_eq!(failure.error.message, "the user rejected tool \"probe\"");
        assert!(!ran(&session));
    }

    #[tokio::test]
    async fn a_seam_failure_propagates_its_code() {
        // No open turn: the service refuses before appending anything, so the
        // pipeline must not return an unlogged grant.
        let session = session();
        let pipeline = pipeline(gate(ApprovalService::new()));
        let failure = failure_of(execute(&pipeline, &context(&session)).await);
        assert_eq!(
            failure.error.code,
            dsh_interaction::APPROVAL_TURN_REQUIRED_CODE
        );
        assert!(!ran(&session));
        assert!(events(&session).is_empty());
    }

    #[tokio::test]
    async fn a_missing_session_makes_the_gate_unavailable() {
        let context = ToolContext::new("c1", std::env::temp_dir());
        let outcome = gate(ApprovalService::new())
            .decide(&call("probe"), &context, None, None)
            .await
            .expect("no seam failure");
        assert_eq!(outcome, ApprovalAnswer::Unavailable);
    }
}
