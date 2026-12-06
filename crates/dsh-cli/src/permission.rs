//! The permission preset, approval policy, and pipeline one app mounts.
//!
//! The base bundle ships three presets (`read-only` + `ask`, `workspace-write` +
//! `ask`, `danger-full-access` + `never`) and an approval service whose default
//! policy follows the preset bundle. `--permission-mode` selects the preset and
//! `--approval-policy` overrides its bundled policy for this run.
//!
//! No approval answerer is mounted: `ask` therefore resolves `unavailable` and
//! fails closed, exactly like the oracle's one-shot headless profile. The
//! service still audits every ask with the `approval/asked` + `approval/decided`
//! pair, and `never` rejects deterministically before any dispatch.
//!
//! # Sandbox wiring
//!
//! [`SandboxSetup`] turns the selected preset into the file-effect policy the
//! filesystem fence and the `bash` tool enforce: `read-only` and
//! `workspace-write` mount [`dsh_fs_sandbox::SandboxWriteFence`] and a
//! [`dsh_sandbox::LocalSandboxProvider`], `danger-full-access` stays unconfined.
//! Additional `--add-dir` roots are granted to both, so the two enforcement
//! layers cannot drift apart.
//!
//! The Windows ACL restricted-token rung is not ported (W11.1), so a confined
//! preset cannot confine anything there. Rather than failing every Windows run,
//! this build records an explicit [`SandboxDegradation`] and leaves the tools
//! unconfined; the caller prints one `dsh:` diagnostic only when a tool actually
//! ran, so the recorded app-case corpus (which runs no tools) keeps its stderr.

use dsh_fs::Fs;
use dsh_fs_sandbox::SandboxWriteFence;
use dsh_interaction::{ApprovalConfig, ApprovalPolicy, ApprovalService};
use dsh_permissions::{
    DEFAULT_PRESET, PermissionGuard, PermissionMode, PermissionPolicy, PermissionPreset,
    ServiceApprovalGate,
};
use dsh_sandbox::{
    HostRunnerProbe, LocalSandboxProvider, SandboxExecutionPolicy, SandboxLocalConfig, SandboxMode,
    SandboxPlatform, SandboxProvider,
};
use dsh_session::SessionHandle;
use dsh_tools::{ApprovalGate, ToolError, ToolGuard, ToolPipeline};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The one `dsh:` diagnostic a degraded confined run reports.
///
/// It names the missing backend rung and points at the recorded decision, so an
/// operator can tell a deliberate degradation from a broken sandbox.
pub const NO_SANDBOX_RUNG_DEGRADATION: &str = "dsh: warning: this run selected a confined sandbox \
     preset, but this platform has no sandbox backend rung (the Linux bubblewrap/Landlock chain, \
     the macOS Seatbelt rung, or the Windows ACL restricted-token rung), so the file tools and \
     bash ran unconfined; see DECISIONS.md (D-016, D-017)";

/// A confined preset this host cannot enforce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxDegradation {
    /// This platform's runner chain has no rung at all.
    NoSandboxRung,
}

impl SandboxDegradation {
    /// The degradation one platform suffers for one mode.
    ///
    /// Only a confined mode can degrade: `danger-full-access` promises no
    /// boundary, so its unconfined composition is the contract rather than a
    /// fallback. Degradation is keyed on the platform's runner CHAIN, not on its
    /// name: every supported platform now has at least one rung (Linux
    /// bubblewrap/Landlock, macOS Seatbelt, Windows the ACL restricted-token
    /// runner), so a Windows confined preset is enforced instead of degrading,
    /// and only a platform with an empty chain degrades. A selected rung that
    /// cannot prepare its host state still fails closed with the provider's coded
    /// `SANDBOX_UNAVAILABLE` / `SANDBOX_PREPARATION_FAILED`, never by running
    /// unconfined.
    #[must_use]
    pub fn for_platform(platform: SandboxPlatform, mode: SandboxMode) -> Option<Self> {
        (mode.is_confined() && platform.chain().is_empty()).then_some(Self::NoSandboxRung)
    }

    /// The one-line `dsh:` diagnostic this degradation prints.
    #[must_use]
    pub fn diagnostic(self) -> &'static str {
        match self {
            Self::NoSandboxRung => NO_SANDBOX_RUNG_DEGRADATION,
        }
    }
}

/// What one run mounts for permissions and approvals.
#[derive(Debug)]
pub struct PermissionSetup {
    /// The resolved preset.
    pub preset: &'static PermissionPreset,
    /// The effective approval policy.
    pub approval_policy: ApprovalPolicy,
    /// The approval service every `Ask` decision resolves through.
    pub approval: Arc<ApprovalService>,
    /// The pipeline handed to the root loop and every child loop.
    pub pipeline: ToolPipeline,
}

impl PermissionSetup {
    /// Resolve the preset and policy, then build the guarded pipeline.
    ///
    /// `permission_mode` is the `--permission-mode` value; when absent the
    /// deployment environment selects the preset, falling back to the shipped
    /// default. `approval_policy` is the `--approval-policy` value; when absent
    /// the preset's bundled policy applies.
    ///
    /// # Errors
    ///
    /// An unknown preset name, or the oracle's policy validation message for an
    /// untrusted approval-policy string.
    pub fn resolve(
        permission_mode: Option<&str>,
        approval_policy: Option<&str>,
    ) -> Result<Self, String> {
        let preset = resolve_preset(permission_mode)?;
        let approval_policy = resolve_approval_policy(preset, approval_policy)?;
        let approval = Arc::new(ApprovalService::with_config(ApprovalConfig {
            policy: approval_policy,
        }));
        let mut pipeline = ToolPipeline::default();
        let guard: Arc<dyn ToolGuard> =
            Arc::new(PermissionGuard::new(PermissionPolicy::from_preset(*preset)));
        pipeline.guards.push(guard);
        let gate: Arc<dyn ApprovalGate> = Arc::new(ServiceApprovalGate::new(Arc::clone(&approval)));
        pipeline.approval = Some(gate);
        Ok(Self {
            preset,
            approval_policy,
            approval,
            pipeline,
        })
    }

    /// Append the preset selection and its two knob facts to a fresh session.
    ///
    /// The oracle pins every fresh session this way; the events are log-only, so
    /// neither model context nor the reported output changes.
    ///
    /// # Errors
    ///
    /// The diagnostic of the first event the session refuses to append.
    /// The sandbox/approval runtime-context sections for this setup.
    #[must_use]
    pub fn runtime_context(&self, cwd: &std::path::Path) -> Vec<dsh_agent_loop::RuntimeSection> {
        let sandbox = match self.preset.name {
            "read-only" => "Current DSH file policy: read-only. Any available operation enforced by the DSH file sandbox cannot modify files in the standing mode. Do not refuse a required modification from this policy alone: try an available tool normally and follow any denial and escalation guidance it returns.".to_owned(),
            "workspace-write" => format!(
                "Current DSH file policy: workspace-write. Any available operation enforced by the DSH file sandbox may modify files under the session workspace: {}. Some platform temporary areas may also be writable.",
                serde_json::to_string(&cwd.to_string_lossy()).unwrap_or_else(|_| "\"\"".to_owned())
            ),
            _ => "Current DSH file policy: danger-full-access. The DSH file sandbox does not restrict file modifications by available operations.".to_owned(),
        };
        let approval = match self.approval_policy {
            dsh_interaction::ApprovalPolicy::Never => "Approval prompts are disabled in this session: actions that require approval are rejected automatically — do not request sandbox escalation (do not set `sandbox_permissions`).".to_owned(),
            dsh_interaction::ApprovalPolicy::Ask => "Approval prompts are enabled in this session: operations that require approval may ask through the configured answerers; without an available answerer, the request fails closed.".to_owned(),
        };
        vec![
            dsh_agent_loop::RuntimeSection {
                name: "sandbox:policy".to_owned(),
                text: sandbox,
            },
            dsh_agent_loop::RuntimeSection {
                name: "approval:policy".to_owned(),
                text: approval,
            },
        ]
    }

    pub fn record(&self, session: &SessionHandle) -> Result<(), String> {
        dsh_permissions::record_preset_selection(session, *self.preset, self.approval_policy)
    }

    /// Whether the mounted approval service has an answerer.
    ///
    /// This build mounts none: `ask` fails closed with `unavailable`.
    #[must_use]
    pub fn is_approval_connected(&self) -> bool {
        self.approval.is_connected()
    }

    /// Resolve the file-effect policy and provider this preset mounts.
    ///
    /// # Errors
    ///
    /// The provider configuration diagnostic (the shipped default is valid).
    pub fn sandbox(
        &self,
        workspace_root: &Path,
        add_dirs: &[PathBuf],
    ) -> Result<SandboxSetup, String> {
        SandboxSetup::resolve(self.preset, workspace_root, add_dirs)
    }
}

/// The sandbox a selected preset mounts in the filesystem and shell tools.
#[derive(Clone)]
pub struct SandboxSetup {
    /// The per-call file-effect policy.
    pub execution: SandboxExecutionPolicy,
    /// The confinement provider, `None` for an unconfined composition (the
    /// danger preset, or a documented degradation).
    pub provider: Option<Arc<dyn SandboxProvider>>,
    /// The documented degradation, when a confined preset cannot be enforced.
    pub degradation: Option<SandboxDegradation>,
}

impl std::fmt::Debug for SandboxSetup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SandboxSetup")
            .field("execution", &self.execution)
            .field("provider", &self.provider.is_some())
            .field("degradation", &self.degradation)
            .finish()
    }
}

impl SandboxSetup {
    /// Resolve the preset's policy and mount this host's provider.
    ///
    /// # Errors
    ///
    /// The provider configuration diagnostic (the shipped default is valid).
    pub fn resolve(
        preset: &PermissionPreset,
        workspace_root: &Path,
        add_dirs: &[PathBuf],
    ) -> Result<Self, String> {
        Self::resolve_for(SandboxPlatform::host(), preset, workspace_root, add_dirs)
    }

    /// Resolve for an explicit platform.
    ///
    /// Tests use this to pin a platform's mapping without the host deciding it;
    /// the provider is constructed over the same platform so a plan asserted
    /// here is the plan that platform would run.
    ///
    /// # Errors
    ///
    /// The provider configuration diagnostic.
    pub fn resolve_for(
        platform: SandboxPlatform,
        preset: &PermissionPreset,
        workspace_root: &Path,
        add_dirs: &[PathBuf],
    ) -> Result<Self, String> {
        let mut execution = SandboxExecutionPolicy::new(sandbox_mode(preset.mode), workspace_root);
        for dir in add_dirs {
            execution
                .additional_writable_roots
                .push(canonical_grant(dir));
        }
        let degradation = SandboxDegradation::for_platform(platform, execution.mode);
        if degradation.is_some() {
            return Ok(Self {
                execution,
                provider: None,
                degradation,
            });
        }
        let config = SandboxLocalConfig::default();
        let probe_timeout_ms = config.probe_timeout_ms;
        let provider = LocalSandboxProvider::new(
            config,
            platform,
            Box::new(HostRunnerProbe::new(probe_timeout_ms)),
        )
        .map_err(|error| format!("sandbox-local: {error}"))?;
        Ok(Self {
            execution,
            provider: Some(Arc::new(provider)),
            degradation: None,
        })
    }

    /// Whether the filesystem tools are confined by this composition.
    ///
    /// A degraded composition mounts no fence: the documented Windows
    /// degradation is "unconfined", never a fence that would pretend.
    #[must_use]
    pub fn confines_files(&self) -> bool {
        self.degradation.is_none() && self.execution.mode.is_confined()
    }

    /// Build the filesystem tools' roots, adding the sandbox fence when the
    /// preset confines mutations.
    ///
    /// # Errors
    ///
    /// The filesystem's own diagnostic for an unresolvable workspace or
    /// `--add-dir` root.
    pub fn filesystem(&self, workspace_root: &Path, add_dirs: &[PathBuf]) -> Result<Fs, ToolError> {
        let mut fs = Fs::new(workspace_root)?;
        for dir in add_dirs {
            fs = fs.with_writable_root(dir)?;
        }
        if self.confines_files() {
            fs = fs.with_write_fence(Arc::new(SandboxWriteFence::fixed(self.execution.clone())));
        }
        Ok(fs)
    }

    /// The `dsh:` diagnostic to print, when a confined preset degraded and a
    /// tool actually ran.
    ///
    /// The gate matters: a run that never invokes a tool behaves exactly as it
    /// did before the sandbox wiring, so a recorded corpus keeps its stderr.
    #[must_use]
    pub fn tool_diagnostic(&self, tool_ran: bool) -> Option<&'static str> {
        match self.degradation {
            Some(degradation) if tool_ran => Some(degradation.diagnostic()),
            _ => None,
        }
    }
}

/// The sandbox mode one permission mode selects.
#[must_use]
pub fn sandbox_mode(mode: PermissionMode) -> SandboxMode {
    match mode {
        PermissionMode::ReadOnly => SandboxMode::ReadOnly,
        PermissionMode::WorkspaceWrite => SandboxMode::WorkspaceWrite,
        PermissionMode::DangerFullAccess => SandboxMode::DangerFullAccess,
    }
}

/// The physical spelling of one granted root, matching the fence's comparison.
fn canonical_grant(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Resolve `--permission-mode`, else the environment, else the shipped default.
///
/// Preset names are exact; the legacy mode aliases the environment parser
/// accepts still resolve to their preset.
fn resolve_preset(permission_mode: Option<&str>) -> Result<&'static PermissionPreset, String> {
    match permission_mode {
        Some(name) => {
            let mode = PermissionMode::parse(name)
                .ok_or_else(|| format!("unknown permission preset '{name}'"))?;
            Ok(preset_for_mode(mode))
        }
        None => match std::env::var("DSH_PERMISSION_MODE") {
            Ok(value) => Ok(match PermissionMode::parse(&value) {
                Some(mode) => preset_for_mode(mode),
                None => default_preset(),
            }),
            Err(_) => Ok(default_preset()),
        },
    }
}

/// The preset that selects `mode`.
fn preset_for_mode(mode: PermissionMode) -> &'static PermissionPreset {
    dsh_permissions::SHIPPED_PRESETS
        .iter()
        .find(|preset| preset.mode == mode)
        .expect("every shipped mode has a preset")
}

/// Resolve `--approval-policy`, else the preset's bundled policy.
fn resolve_approval_policy(
    preset: &'static PermissionPreset,
    approval_policy: Option<&str>,
) -> Result<ApprovalPolicy, String> {
    match approval_policy {
        Some(name) => Ok(ApprovalConfig::resolve(name)?.policy),
        None => Ok(preset.approval_policy()),
    }
}

/// The preset that supplies the shipped default.
fn default_preset() -> &'static PermissionPreset {
    PermissionPreset::parse(DEFAULT_PRESET).expect("the shipped default preset exists")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_tools::{
        PreDecision, PreToolPolicy, Tool, ToolCall, ToolContext, ToolError, ToolExecutionResult,
        ToolOutput, ToolPipeline, ToolRegistry, object_schema,
    };
    use dsh_types::SessionId;
    use serde_json::{Value, json};

    fn session() -> SessionHandle {
        SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("cli-permission"),
            1,
        )))
    }

    fn open_turn(session: &SessionHandle) {
        session
            .append("turn/start", json!({"turn": 1}), None, Vec::new())
            .expect("turn start");
    }

    fn context(session: &SessionHandle) -> ToolContext {
        let mut context = ToolContext::new("c1", std::env::temp_dir());
        context.session = Some(session.clone());
        context
    }

    fn events(session: &SessionHandle) -> Vec<(String, Value)> {
        session
            .snapshot()
            .events
            .into_iter()
            .map(|event| (event.event_type, event.data))
            .collect()
    }

    struct Ask;

    impl PreToolPolicy for Ask {
        fn decide(&self, _call: &ToolCall) -> PreDecision {
            PreDecision::Ask {
                reason: None,
                display_reason: None,
            }
        }
    }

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
            _context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::new(json!({}), Vec::new()))
        }
    }

    fn asking_pipeline(setup: &PermissionSetup) -> ToolPipeline {
        let mut pipeline = setup.pipeline.clone();
        pipeline.pre.push(Arc::new(Ask));
        pipeline
    }

    async fn ask_once(pipeline: &ToolPipeline, context: &ToolContext) -> ToolExecutionResult {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Probe)).expect("register");
        registry
            .execute(ToolCall::new("c1", "probe", json!({})), context, pipeline)
            .await
    }

    #[test]
    fn the_preset_bundles_its_approval_policy() {
        let read_only = PermissionSetup::resolve(Some("read-only"), None).expect("read-only");
        assert_eq!(read_only.approval_policy, ApprovalPolicy::Ask);
        assert_eq!(
            read_only.preset,
            PermissionPreset::parse("read-only").expect("preset")
        );
        let workspace = PermissionSetup::resolve(Some("workspace-write"), None).expect("write");
        assert_eq!(workspace.approval_policy, ApprovalPolicy::Ask);
        let danger = PermissionSetup::resolve(Some("danger-full-access"), None).expect("danger");
        assert_eq!(danger.approval_policy, ApprovalPolicy::Never);
    }

    #[test]
    fn the_flag_overrides_the_presets_policy() {
        let setup = PermissionSetup::resolve(Some("workspace-write"), Some("never"))
            .expect("never override");
        assert_eq!(setup.approval_policy, ApprovalPolicy::Never);
        assert_eq!(setup.approval.config().policy, ApprovalPolicy::Never);
        let setup = PermissionSetup::resolve(Some("danger-full-access"), Some("ask"))
            .expect("ask override");
        assert_eq!(setup.approval_policy, ApprovalPolicy::Ask);
    }

    #[test]
    fn unknown_values_are_refused() {
        assert_eq!(
            PermissionSetup::resolve(Some("sometimes"), None).expect_err("preset"),
            "unknown permission preset 'sometimes'"
        );
        assert_eq!(
            PermissionSetup::resolve(None, Some("sometimes")).expect_err("policy"),
            "approval policy must be one of \"ask\" or \"never\""
        );
    }

    #[test]
    fn a_run_pins_the_preset_and_its_knobs() {
        let session = session();
        let setup =
            PermissionSetup::resolve(Some("danger-full-access"), Some("ask")).expect("setup");
        setup.record(&session).expect("record");
        assert_eq!(
            events(&session),
            vec![
                (
                    "permission/preset".to_owned(),
                    json!({"preset": "danger-full-access"})
                ),
                (
                    "sandbox/mode".to_owned(),
                    json!({"mode": "danger-full-access"})
                ),
                ("approval/policy".to_owned(), json!({"policy": "ask"})),
            ]
        );
    }

    #[tokio::test]
    async fn ask_fails_closed_without_an_approval_channel() {
        let session = session();
        open_turn(&session);
        let setup = PermissionSetup::resolve(Some("workspace-write"), Some("ask")).expect("setup");
        assert!(!setup.is_approval_connected());
        let result = ask_once(&asking_pipeline(&setup), &context(&session)).await;
        let failure = match result {
            ToolExecutionResult::Failure(failure) => failure,
            other => panic!("expected a fail-closed refusal, got {other:?}"),
        };
        assert_eq!(failure.error.code, "APPROVAL_UNAVAILABLE");
        assert_eq!(
            failure.error.message,
            "tool \"probe\" requires approval, but no approval channel is available"
        );
        // The ask is still audited, so the refusal is reconstructible.
        let recorded = events(&session);
        assert_eq!(recorded[1].0, "approval/asked");
        assert_eq!(recorded[1].1["toolName"], "probe");
        assert_eq!(recorded[2].0, "approval/decided");
        assert_eq!(recorded[2].1["outcome"], "unavailable");
    }

    #[tokio::test]
    async fn never_rejects_without_an_answerer() {
        let session = session();
        open_turn(&session);
        let setup =
            PermissionSetup::resolve(Some("workspace-write"), Some("never")).expect("setup");
        let result = ask_once(&asking_pipeline(&setup), &context(&session)).await;
        let failure = match result {
            ToolExecutionResult::Failure(failure) => failure,
            other => panic!("expected a deterministic rejection, got {other:?}"),
        };
        assert_eq!(failure.error.code, "APPROVAL_REJECTED");
        assert_eq!(failure.error.message, "the user rejected tool \"probe\"");
    }

    // ----- sandbox wiring -------------------------------------------------

    /// A unique existing directory for one sandbox test.
    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsh-cli-sandbox-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    fn preset(name: &str) -> &'static PermissionPreset {
        PermissionPreset::parse(name).expect("shipped preset")
    }

    /// The per-call policy one preset maps onto, independent of the host.
    #[test]
    fn every_preset_maps_onto_its_sandbox_mode() {
        for (name, expected) in [
            ("read-only", SandboxMode::ReadOnly),
            ("workspace-write", SandboxMode::WorkspaceWrite),
            ("danger-full-access", SandboxMode::DangerFullAccess),
        ] {
            let root = scratch();
            let setup = SandboxSetup::resolve_for(SandboxPlatform::Linux, preset(name), &root, &[])
                .expect("sandbox setup");
            assert_eq!(setup.execution.mode, expected, "{name}");
            assert_eq!(setup.execution.workspace_root, root, "{name}");
            assert_eq!(setup.degradation, None, "{name}");
            assert_eq!(setup.confines_files(), expected.is_confined(), "{name}");
            assert!(setup.provider.is_some(), "{name}");
        }
    }

    #[test]
    fn add_dirs_extend_the_policy_and_the_filesystem_together() {
        let root = scratch();
        let extra = scratch();
        let setup = SandboxSetup::resolve_for(
            SandboxPlatform::host(),
            preset("workspace-write"),
            &root,
            std::slice::from_ref(&extra),
        )
        .expect("sandbox setup");
        let physical = std::fs::canonicalize(&extra).expect("canonical extra");
        assert_eq!(
            setup.execution.additional_writable_roots,
            vec![physical.clone()]
        );
        // Windows exposes the granted root through the ACL provider; its path
        // normalization is covered by the Windows sandbox tests. The POSIX
        // filesystem/fence layers are the cross-layer contract checked here.
        #[cfg(unix)]
        {
            let fs = setup
                .filesystem(&root, std::slice::from_ref(&extra))
                .expect("filesystem");
            fs.resolve_write(&physical.join("granted.txt").display().to_string())
                .expect("the extra root is writable to both layers");
        }
    }

    #[test]
    fn a_read_only_preset_fences_mutations_with_the_shared_marker() {
        let root = scratch();
        let setup =
            SandboxSetup::resolve_for(SandboxPlatform::Linux, preset("read-only"), &root, &[])
                .expect("sandbox setup");
        let fs = setup.filesystem(&root, &[]).expect("filesystem");
        let error = fs
            .resolve_write("denied.txt")
            .expect_err("read-only denies");
        assert_eq!(error.code, dsh_fs_sandbox::FS_SANDBOX_DENIED);
        assert_eq!(
            error.message,
            "[sandbox: file access denied under read-only mode]"
        );
    }

    /// A unique existing directory outside the platform temp area.
    ///
    /// `workspace-write` grants the platform temp area by contract, so a fence
    /// denial can only be observed on a path that is not inside it.
    fn scratch_outside_temp() -> PathBuf {
        let dir = std::env::current_dir()
            .expect("working directory")
            .join("target")
            .join(format!("dsh-cli-sandbox-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    #[test]
    fn the_workspace_fence_narrows_the_filesystems_own_roots() {
        let root = scratch();
        let extra = scratch_outside_temp();
        // The policy does not grant the extra root; only the filesystem does,
        // so the fence is the layer that refuses.
        let setup = SandboxSetup::resolve_for(
            SandboxPlatform::Linux,
            preset("workspace-write"),
            &root,
            &[],
        )
        .expect("sandbox setup");
        let fs = setup
            .filesystem(&root, std::slice::from_ref(&extra))
            .expect("filesystem");
        let error = fs
            .resolve_write(&extra.join("denied.txt").display().to_string())
            .expect_err("outside the sandbox policy");
        assert_eq!(error.code, dsh_fs_sandbox::FS_SANDBOX_DENIED);
        assert_eq!(
            error.message,
            "[sandbox: file access denied under workspace-write mode]"
        );
        std::fs::remove_dir_all(&extra).expect("remove scratch");
    }

    #[test]
    fn a_platform_without_a_chain_degrades_with_one_diagnostic() {
        let root = scratch();
        // No supported platform degrades: each has at least one runner rung.
        for platform in [
            SandboxPlatform::Linux,
            SandboxPlatform::MacOs,
            SandboxPlatform::Windows,
        ] {
            let setup = SandboxSetup::resolve_for(platform, preset("workspace-write"), &root, &[])
                .expect("sandbox setup");
            assert_eq!(setup.degradation, None, "{platform:?}");
            assert_eq!(setup.provider.is_some(), !platform.chain().is_empty());
        }
        // A confined preset on a chain-less platform is the degraded case: it
        // mounts no fence, mounts no provider, and reports one diagnostic.
        let setup = SandboxSetup::resolve_for(
            SandboxPlatform::Other,
            preset("workspace-write"),
            &root,
            &[],
        )
        .expect("sandbox setup");
        assert_eq!(setup.degradation, Some(SandboxDegradation::NoSandboxRung));
        assert!(!setup.confines_files());
        assert!(setup.provider.is_none());
        // The diagnostic is gated on a tool actually running, so a corpus that
        // never invokes a tool keeps its recorded stderr.
        assert_eq!(setup.tool_diagnostic(false), None);
        let diagnostic = setup.tool_diagnostic(true).expect("diagnostic");
        assert!(diagnostic.starts_with("dsh: "), "{diagnostic}");
        assert!(
            diagnostic.contains("no sandbox backend rung"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("DECISIONS.md"), "{diagnostic}");
        // The degraded filesystem is unfenced, not a fence that pretends.
        let fs = setup.filesystem(&root, &[]).expect("filesystem");
        fs.resolve_write("ok.txt").expect("unfenced");
        // danger-full-access is unconfined by contract, never a degradation.
        let danger = SandboxSetup::resolve_for(
            SandboxPlatform::Other,
            preset("danger-full-access"),
            &root,
            &[],
        )
        .expect("sandbox setup");
        assert_eq!(danger.degradation, None);
        assert_eq!(danger.tool_diagnostic(true), None);
        assert!(!danger.confines_files());
    }

    #[test]
    fn a_windows_confined_preset_is_enforced_by_the_acl_rung() {
        let root = scratch();
        let setup = SandboxSetup::resolve_for(
            SandboxPlatform::Windows,
            preset("workspace-write"),
            &root,
            &[],
        )
        .expect("sandbox setup");
        // The Windows rung is ported, so a confined preset is a real boundary
        // now: the provider is mounted and the filesystem is fenced.
        assert_eq!(setup.degradation, None);
        assert!(setup.confines_files());
        assert!(setup.provider.is_some());
        let fs = setup.filesystem(&root, &[]).expect("filesystem");
        fs.resolve_write("ok.txt").expect("inside the workspace");
        assert!(setup.tool_diagnostic(true).is_none());
    }

    /// A probe that reports bwrap only; no backend is executed.
    #[cfg(unix)]
    struct BwrapProbe;

    #[cfg(unix)]
    impl dsh_sandbox::RunnerProbe for BwrapProbe {
        fn bwrap(&self) -> bool {
            true
        }

        fn landlock(&self, _launcher: &std::path::Path) -> Option<dsh_sandbox::SandboxEnforcement> {
            None
        }

        fn seatbelt(&self) -> bool {
            false
        }
    }

    #[cfg(unix)]
    #[test]
    fn linux_confines_a_bash_command_under_the_workspace_and_extra_roots() {
        let root = scratch();
        let extra = scratch();
        let setup = SandboxSetup::resolve_for(
            SandboxPlatform::Linux,
            preset("workspace-write"),
            &root,
            std::slice::from_ref(&extra),
        )
        .expect("sandbox setup");
        let plan =
            dsh_sandbox::resolve_plan(&setup.execution, SandboxPlatform::Linux, &BwrapProbe, None)
                .expect("confinement plan");
        assert!(plan.is_confined());
        let argv = plan.wrap(&["bash".to_owned(), "-c".to_owned(), "echo hi".to_owned()]);
        assert_eq!(argv.first().map(String::as_str), Some("bwrap"));
        let physical_root = std::fs::canonicalize(&root).expect("canonical root");
        let physical_extra = std::fs::canonicalize(&extra).expect("canonical extra");
        for grant in [physical_root, physical_extra] {
            let spelling = grant.to_string_lossy().into_owned();
            assert!(
                argv.windows(3).any(|window| window[0] == "--bind"
                    && window[1] == spelling
                    && window[2] == spelling),
                "missing a writable bind for {grant:?}: {argv:?}"
            );
        }
        assert_eq!(&argv[argv.len() - 4..], ["--", "bash", "-c", "echo hi"]);
    }

    /// A provider that never confines: escalation refusals must happen first.
    #[derive(Debug)]
    struct UnusedProvider;

    impl dsh_sandbox::SandboxProvider for UnusedProvider {
        fn confine(
            &self,
            _argv: &[String],
            _policy: &dsh_sandbox::SandboxPolicy,
        ) -> Result<dsh_sandbox::ConfinedArgv, dsh_sandbox::SandboxError> {
            panic!("an escalation refusal must never reach the provider")
        }
    }

    fn sandboxed_bash(approval: Option<Arc<ApprovalService>>) -> dsh_shell::BashTool {
        let mut tool = dsh_shell::BashTool::new(dsh_shell::ShellConfig::default())
            .expect("bash tool")
            .with_sandbox_provider(Arc::new(UnusedProvider))
            .with_sandbox_policy(Arc::new(dsh_shell::FixedSandboxPolicy(
                SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, std::env::temp_dir()),
            )));
        if let Some(approval) = approval {
            tool = tool.with_escalation_approval(approval);
        }
        tool
    }

    fn escalation_arguments() -> Value {
        json!({
            "command": "true",
            "description": "escalate",
            "sandbox_permissions": "danger-full-access",
            "justification": "the test needs a wider write",
        })
    }

    #[test]
    fn escalation_is_advertised_only_with_a_sandboxing_executor() {
        let plain = dsh_shell::BashTool::new(dsh_shell::ShellConfig::default()).expect("bash tool");
        assert!(
            plain.parameters()["properties"]
                .as_object()
                .expect("properties")
                .get("sandbox_permissions")
                .is_none()
        );
        let sandboxed = sandboxed_bash(None);
        assert!(sandboxed.escalation_advertised());
        let schema = sandboxed.parameters();
        assert_eq!(
            schema["properties"]["sandbox_permissions"]["enum"],
            json!(["workspace-write", "danger-full-access"])
        );
        assert!(
            schema["properties"]["sandbox_permissions"]["description"]
                .as_str()
                .expect("description")
                .contains("asks the user for approval")
        );
        dsh_tools::assert_supported_json_schema(&schema).expect("supported schema");
    }

    struct Rejecting;

    #[async_trait::async_trait]
    impl dsh_interaction::ApprovalChannel for Rejecting {
        async fn decide(
            &self,
            _request: &dsh_interaction::ApprovalRequest,
        ) -> Result<dsh_interaction::ApprovalOutcome, dsh_interaction::ApprovalFailure> {
            Ok(dsh_interaction::ApprovalOutcome::Rejected)
        }
    }

    #[tokio::test]
    async fn an_escalation_without_an_approval_service_fails_closed() {
        let session = session();
        open_turn(&session);
        let context = context(&session);
        let error = sandboxed_bash(None)
            .execute(&escalation_arguments(), &context)
            .await
            .expect_err("no approval service");
        assert_eq!(error.code, dsh_permissions::SANDBOX_ESCALATION_UNAVAILABLE);
        assert!(
            error.message.contains("no approval service is composed"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_rejected_escalation_reports_the_oracle_denial_text() {
        let session = session();
        open_turn(&session);
        let service = Arc::new(ApprovalService::with_channel(
            ApprovalConfig {
                policy: ApprovalPolicy::Ask,
            },
            Arc::new(Rejecting),
        ));
        let tool = sandboxed_bash(Some(service));
        let error = tool
            .execute(&escalation_arguments(), &context(&session))
            .await
            .expect_err("the user rejected the escalation");
        assert_eq!(error.code, dsh_permissions::SANDBOX_ESCALATION_REJECTED);
        assert_eq!(
            error.message,
            "the user rejected escalating this command to \"danger-full-access\"; it stays \
             denied, so stop and explain instead of working around it"
        );
        // The ask is audited, so the refusal is reconstructible from the log.
        let recorded = events(&session);
        assert!(
            recorded
                .iter()
                .any(|(event, data)| event == "approval/asked"
                    && data["toolName"] == "bash"
                    && data["reason"]
                        == "escalate sandbox to danger-full-access: the test needs a wider write")
        );
    }
}
