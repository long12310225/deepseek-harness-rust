//! Composition of the tool surface this build actually mounts.
//!
//! # Registry ownership
//!
//! [`AgentLoop`](dsh_agent_loop::AgentLoop) borrows its tool registry; a
//! [`SubagentManager`] owns the [`LoopDependencies`] it runs child turns over,
//! and the delegation and Team tools must be registered in the same registry
//! those children see. That is a cycle: the registry needs the manager, the
//! manager needs the registry.
//!
//! The composer breaks it with a [`ToolRegistrySlot`] instead of a shared lock:
//!
//! 1. connect the MCP servers (an async step that must precede registration),
//! 2. register every tool that needs no manager,
//! 3. build the manager over a slot that is still empty,
//! 4. register the manager's delegation, control, and Team tools,
//! 5. publish the finished registry into the slot, exactly once.
//!
//! The loop and the manager then share one immutable `Arc<ToolRegistry>` for the
//! life of the process. Nothing borrows a registry across a turn and no lock
//! guards a tool call, so `Arc<Mutex<ToolRegistry>>` never enters the design.
//!
//! # Deployment seams
//!
//! The oracle mounts MCP servers, Team mode, and context compaction from the
//! Cordis profile, which this port has no source for yet (Wave 7). This build
//! exposes the same services through explicit environment seams instead:
//!
//! - [`MCP_CONFIG_ENV`] names a JSON document of `mcp-client` server entries.
//!   Unset registers no MCP tool and changes nothing else.
//! - [`TEAM_ENV`] selects Team mode for the root agent. Unset leaves Team
//!   disabled: the Team tools stay registered and fail closed with
//!   `TEAM_DISABLED`, exactly as `dsh-team` documents.
//! - [`COMPACTION_CONTEXT_WINDOW_ENV`] declares the routed model's context
//!   window and, with [`COMPACTION_CONFIG_ENV`], installs the compaction hook at
//!   the loop's step boundary. Both unset install nothing.
//!
//! See `compat/README.md`.

use dsh_agent_loop::{LoopConfig, LoopDependencies, PreStepContext, PreStepHook, ToolRegistrySlot};
use dsh_fs::Fs;
use dsh_interaction::ApprovalService;
use dsh_llm::LlmAdapter;
use dsh_lsp::{LocalLspComposition, LocalLspServers, LspRegistry, compose_local_servers};
use dsh_office_kit::{OfficeKit, OfficeKitConfig, UnavailableEngine};
use dsh_plugin_bridge::PluginBridge;
use dsh_sandbox::SandboxProvider;
use dsh_session::SessionHandle;
use dsh_shell::{FixedSandboxPolicy, SandboxPolicyResolver};
use dsh_subagent::{
    DEFAULT_MAX_ACTIVE_SUBAGENTS, DelegationToolConfig, ProviderProfile, SubagentManager,
    register_control_tools, register_delegation_tool,
};
use dsh_team::{DEFAULT_MAX_TASKS, TeamBoard, register_team_tools};
use dsh_tool_document::{DocumentImageMode, DocumentToolConfig, DocumentTools};
use dsh_tools::{ToolPipeline, ToolRegistry};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Environment variable naming the JSON MCP deployment document.
pub const MCP_CONFIG_ENV: &str = "DSH_MCP_CONFIG";
/// Environment variable selecting Team mode for the root agent.
pub const TEAM_ENV: &str = "DSH_TEAM";
/// Environment variable declaring the routed model's context window in tokens.
pub const COMPACTION_CONTEXT_WINDOW_ENV: &str = "DSH_COMPACTION_CONTEXT_WINDOW";
/// Environment variable naming the JSON compaction policy document.
pub const COMPACTION_CONFIG_ENV: &str = "DSH_COMPACTION_CONFIG";
/// Environment variable naming the JSON local LSP server table.
pub const LSP_CONFIG_ENV: &str = "DSH_LSP_CONFIG";
/// Environment variable selecting the Office document tools.
pub const OFFICE_TOOLS_ENV: &str = "DSH_OFFICE_TOOLS";
/// Environment variable naming the Office output directory.
pub const OFFICE_OUTPUT_DIR_ENV: &str = "DSH_OFFICE_OUTPUT_DIR";
/// Environment variable selecting whether rendered images are exposed.
pub const OFFICE_IMAGES_ENV: &str = "DSH_OFFICE_IMAGES";

/// Whether the PTC `run_code` tool is mounted.
pub const PTC_ENV: &str = "DSH_PTC";

/// The sandbox seam the `bash` tool mounts.
///
/// A confined preset mounts all three: the provider wraps the command, the
/// resolver answers each call's policy, and the approval service resolves a
/// `sandbox_permissions` escalation. `danger-full-access` mounts none of them and
/// a documented degradation also mounts none (the tools then run unconfined).
#[derive(Clone, Default)]
pub struct ShellSandbox {
    /// The confinement provider, when this host can confine.
    pub provider: Option<Arc<dyn SandboxProvider>>,
    /// The per-call policy resolver, mounted with a provider.
    pub policy: Option<Arc<dyn SandboxPolicyResolver>>,
    /// The approval service an escalation asks, mounted with a provider.
    pub approval: Option<Arc<ApprovalService>>,
}

impl ShellSandbox {
    /// Compose the shell seam for one resolved sandbox setup.
    #[must_use]
    pub fn from_setup(
        setup: &crate::permission::SandboxSetup,
        approval: Arc<ApprovalService>,
    ) -> Self {
        match &setup.provider {
            None => Self::default(),
            Some(provider) => Self {
                provider: Some(Arc::clone(provider)),
                policy: Some(Arc::new(FixedSandboxPolicy(setup.execution.clone()))),
                approval: Some(approval),
            },
        }
    }
}

/// What one app must hand the composer.
pub struct SurfaceRequest<'a> {
    /// The model adapter; owned because the subagent manager runs child turns.
    pub adapter: Arc<dyn LlmAdapter>,
    /// The live plugin sidecar, when the deployment supplies one.
    pub bridge: Option<Arc<PluginBridge>>,
    /// Whether this surface owns the bridge and shuts it down on dispose.
    pub bridge_owned: bool,
    /// The permission pipeline shared by the root loop and every child loop.
    pub pipeline: Arc<ToolPipeline>,
    /// The filesystem tool roots.
    pub fs: Fs,
    /// The sandbox seam the `bash` tool mounts.
    pub shell_sandbox: ShellSandbox,
    /// Background job registry.
    pub jobs: Arc<dsh_jobs::JobRegistry>,
    /// Directory searched for `SKILL.md`.
    pub skills_root: &'a Path,
    /// Additional skill providers, composed after the filesystem root.
    pub skill_providers: &'a [Arc<dyn dsh_skill::SkillProvider>],
    /// Working directory the loop runs in.
    pub cwd: &'a Path,
    /// Provider route of the root agent.
    pub provider: &'a str,
    /// Model id of the root agent.
    pub model: &'a str,
    /// The root agent's own session log.
    pub session: SessionHandle,
    /// The root agent's identity, which owns the shared Team board.
    pub root_agent_id: String,
    /// The persona/environment prompt every tool section is appended to.
    pub system: String,
}

/// The composed surface one app runs on.
pub struct ToolSurface {
    /// The published registry the root loop borrows.
    pub registry: Arc<ToolRegistry>,
    /// The permission pipeline shared with every child loop.
    pub pipeline: Arc<ToolPipeline>,
    /// The subagent manager behind the delegation and control tools.
    pub manager: Arc<SubagentManager>,
    /// The root agent's prompt with every mounted tool section appended.
    pub system: String,
    /// The boundary hook the loop must install, when compaction is configured.
    pub pre_step: Option<Arc<dyn PreStepHook>>,
    /// The live MCP fleet, when `DSH_MCP_CONFIG` named servers.
    mcp: Option<Arc<dsh_mcp::McpRegistry>>,
    /// The composed local LSP providers, when `DSH_LSP_CONFIG` named servers.
    lsp: Option<LspSurface>,
    /// The composed Office provider and tools, when `DSH_OFFICE_TOOLS` is on.
    office: Option<OfficeSurface>,
    /// The live plugin sidecar whose tools are registered.
    pub bridge: Option<Arc<PluginBridge>>,
    /// Whether this surface owns the bridge and shuts it down on dispose.
    bridge_owned: bool,
    /// Watches sidecar tool registrations and applies them to the registry.
    bridge_task: Option<tokio::task::JoinHandle<()>>,
}

/// What the deployment asked this build to mount.
///
/// The environment is read once, at the edge; composition itself takes this
/// selection so it can be exercised without touching process globals.
#[derive(Clone, Debug, Default)]
pub struct SurfaceSelection {
    /// Team mode selection for the root agent.
    pub team_enabled: bool,
    /// Routed model context window in tokens, when compaction is configured.
    pub compaction_window: Option<u64>,
    /// Compaction policy document text, when the deployment supplied one.
    pub compaction_config: Option<String>,
    /// MCP server document text, when `DSH_MCP_CONFIG` named a file.
    pub mcp_config: Option<String>,
    /// Local LSP server-table text, when `DSH_LSP_CONFIG` named a file.
    pub lsp_config: Option<String>,
    /// Whether the Office document tools are mounted.
    pub office_tools: bool,
    /// Absolute Office output directory.
    pub office_output_dir: std::path::PathBuf,
    /// Whether render returns image attachments rather than refusing.
    pub office_images: bool,
    /// Whether the PTC `run_code` tool is mounted.
    pub ptc: bool,
}

impl SurfaceSelection {
    /// Read the deployment selection from the environment.
    pub fn from_env() -> Result<Self, String> {
        let mcp_config = match std::env::var_os(MCP_CONFIG_ENV) {
            None => None,
            Some(path) => {
                let path = std::path::PathBuf::from(path);
                Some(std::fs::read_to_string(&path).map_err(|error| {
                    format!("{MCP_CONFIG_ENV} ({}): {error}", path.to_string_lossy())
                })?)
            }
        };
        let lsp_config = match std::env::var_os(LSP_CONFIG_ENV) {
            None => None,
            Some(path) => {
                let path = std::path::PathBuf::from(path);
                Some(std::fs::read_to_string(&path).map_err(|error| {
                    format!("{LSP_CONFIG_ENV} ({}): {error}", path.to_string_lossy())
                })?)
            }
        };
        let compaction_window = match std::env::var(COMPACTION_CONTEXT_WINDOW_ENV) {
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => return Err(format!("{COMPACTION_CONTEXT_WINDOW_ENV}: {error}")),
            Ok(value) => match value.trim().parse::<u64>() {
                Ok(window) => Some(window),
                Err(_) => {
                    return Err(format!(
                        "{COMPACTION_CONTEXT_WINDOW_ENV} must be a positive integer (got {value:?})"
                    ));
                }
            },
        };
        if compaction_window == Some(0) {
            return Err(format!(
                "{COMPACTION_CONTEXT_WINDOW_ENV} must be a positive integer"
            ));
        }
        let compaction_config = match std::env::var_os(COMPACTION_CONFIG_ENV) {
            None => None,
            Some(path) => {
                let path = std::path::PathBuf::from(path);
                Some(std::fs::read_to_string(&path).map_err(|error| {
                    format!(
                        "{COMPACTION_CONFIG_ENV} ({}): {error}",
                        path.to_string_lossy()
                    )
                })?)
            }
        };
        let office_tools = match std::env::var(OFFICE_TOOLS_ENV) {
            Err(std::env::VarError::NotPresent) => false,
            Err(error) => return Err(format!("{OFFICE_TOOLS_ENV}: {error}")),
            Ok(value) => parse_switch(OFFICE_TOOLS_ENV, Some(&value))?,
        };
        let office_output_dir = std::env::var_os(OFFICE_OUTPUT_DIR_ENV).map_or_else(
            || std::env::temp_dir().join("dsh-office-kit"),
            std::path::PathBuf::from,
        );
        let office_images = match std::env::var(OFFICE_IMAGES_ENV) {
            Err(std::env::VarError::NotPresent) => false,
            Err(error) => return Err(format!("{OFFICE_IMAGES_ENV}: {error}")),
            Ok(value) => parse_image_mode(Some(&value))?,
        };
        let ptc = match std::env::var(PTC_ENV) {
            Err(std::env::VarError::NotPresent) => false,
            Err(error) => return Err(format!("{PTC_ENV}: {error}")),
            Ok(value) => parse_switch(PTC_ENV, Some(&value))?,
        };
        Ok(Self {
            team_enabled: team_enabled_from_env()?,
            compaction_window,
            compaction_config,
            mcp_config,
            lsp_config,
            office_tools,
            office_output_dir,
            office_images,
            ptc,
        })
    }
}

impl ToolSurface {
    /// Release every service the surface started.
    ///
    /// Children are cancelled and joined, and each MCP server is closed, because
    /// mounting a service is an effect that owns a dispose path.
    pub async fn dispose(&self) {
        self.manager.drain().await;
        if let Some(mcp) = &self.mcp {
            mcp.dispose().await;
        }
        if let Some(lsp) = &self.lsp {
            lsp.dispose().await;
        }
        if let Some(office) = &self.office {
            office.dispose().await;
        }
        if let Some(task) = &self.bridge_task {
            task.abort();
        }
        if self.bridge_owned
            && let Some(bridge) = &self.bridge
            && let Err(error) = bridge.shutdown().await
        {
            eprintln!("[plugins] shutdown: {error}");
        }
    }
}

/// Compose the tool surface and the services registered in it.
pub async fn compose(request: SurfaceRequest<'_>) -> Result<ToolSurface, String> {
    compose_selected(request, SurfaceSelection::from_env()?).await
}

/// Compose with an explicit deployment selection.
pub async fn compose_selected(
    request: SurfaceRequest<'_>,
    selection: SurfaceSelection,
) -> Result<ToolSurface, String> {
    let team_enabled = selection.team_enabled;
    let compaction = compaction_hook(&request, &selection)?;
    let mcp = connect_mcp(selection.mcp_config.as_deref()).await?;
    let lsp = match selection.lsp_config.as_deref() {
        None => None,
        Some(text) => Some(compose_lsp(text)?),
    };
    let office = if selection.office_tools {
        Some(compose_office(&selection.office_output_dir, selection.office_images).await?)
    } else {
        None
    };
    let cua_helper = linux_cua_helper(request.bridge.as_ref());
    // Assembled before the request is consumed: the prompt must describe every
    // service the registry is about to mount.
    let system = system_prompt(
        &request,
        team_enabled,
        mcp.as_deref(),
        lsp.is_some(),
        cua_helper.is_some(),
    );

    let mut registry = ToolRegistry::new();
    register_base_tools(
        &mut registry,
        request.fs,
        request.jobs,
        request.skills_root,
        request.skill_providers,
        &request.shell_sandbox,
    )?;
    if let Some(mcp) = &mcp {
        mcp.register_tools(&mut registry)?;
        mcp.register_resource_tools(&mut registry)?;
    }
    if let Some(lsp) = &lsp {
        registry.register(Arc::new(lsp.tool()?))?;
    }
    if let Some(office) = &office {
        for tool in &office.tools {
            registry.register(Arc::clone(tool))?;
        }
    }
    if let Some(helper) = cua_helper {
        let node =
            std::env::var_os("DSH_NODE").map_or_else(|| PathBuf::from("node"), PathBuf::from);
        let config = dsh_ptc::NodePtcConfig {
            node_executable: node,
            ..dsh_ptc::NodePtcConfig::default()
        };
        let cua = Arc::new(dsh_browser::linux_cua::LinuxCua::new(helper));
        for tool in dsh_browser::linux_cua::linux_cua_tools(cua, config)? {
            registry
                .register(tool)
                .map_err(|error| format!("cua-linux: {error}"))?;
        }
    }

    // Cycle break: the manager is created over an empty slot, its tools are
    // registered, and only then is the finished registry published.
    let slot = ToolRegistrySlot::new();
    let mut child_template = LoopConfig::new(request.provider, request.model);
    child_template.working_dir = request.cwd.to_path_buf();
    child_template.system = Some(system.clone());
    child_template.pre_step = compaction.hook.clone();
    let dependencies = LoopDependencies::shared(
        Arc::clone(&request.adapter),
        slot.clone(),
        Arc::clone(&request.pipeline),
    );
    let manager = SubagentManager::new(dependencies, child_template, DEFAULT_MAX_ACTIVE_SUBAGENTS);
    manager
        .register_provider(ProviderProfile::spawn("spawn"))
        .map_err(|error| error.to_string())?;
    manager
        .register_provider(ProviderProfile::fork("fork"))
        .map_err(|error| error.to_string())?;
    register_delegation_tool(
        &mut registry,
        Arc::clone(&manager),
        &DelegationToolConfig::spawn(),
    )?;
    register_delegation_tool(
        &mut registry,
        Arc::clone(&manager),
        &DelegationToolConfig::fork(),
    )?;
    register_control_tools(&mut registry, Arc::clone(&manager), true)?;

    let board = Arc::new(TeamBoard::new(request.root_agent_id, DEFAULT_MAX_TASKS));
    board.attach_session(request.session);
    board
        .set_enabled(team_enabled)
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    register_team_tools(&mut registry, board, Arc::clone(&manager))?;
    let bridge_updates = request.bridge.as_ref().map(|bridge| bridge.reloads());
    let mut installed_bridge_tools = Vec::new();
    if let Some(bridge) = &request.bridge {
        let installation = bridge.register_tools(&registry);
        installed_bridge_tools = installation.names().to_vec();
        for (name, reason) in installation.failures() {
            eprintln!("[plugins] tool {name}: {reason}");
        }
    }

    let registry = Arc::new(registry);
    if selection.ptc {
        let node = std::env::var_os("DSH_NODE").map_or_else(
            || std::path::PathBuf::from("node"),
            std::path::PathBuf::from,
        );
        let runtime = Arc::new(
            dsh_ptc::NodePtcRuntime::new(dsh_ptc::NodePtcConfig {
                node_executable: node,
                ..dsh_ptc::NodePtcConfig::default()
            })
            .map_err(|error| format!("ptc-runtime-node: {error}"))?,
        );
        let tool = dsh_ptc::RunCodeTool::new(
            runtime,
            Arc::clone(&registry),
            Arc::clone(&request.pipeline),
            dsh_ptc::PtcCallLimits::default(),
        )?;
        registry
            .register(Arc::new(tool))
            .map_err(|error| format!("run_code: {error}"))?;
    }
    slot.publish(Arc::clone(&registry))
        .map_err(|_| "the tool registry was published twice".to_owned())?;
    let bridge_task = match (&request.bridge, bridge_updates) {
        (Some(bridge), Some(mut receiver)) => {
            let registry = Arc::clone(&registry);
            let bridge = Arc::clone(bridge);
            Some(tokio::spawn(async move {
                let mut installed = installed_bridge_tools;
                loop {
                    if receiver.recv().await.is_err() {
                        break;
                    }
                    for name in &installed {
                        registry.remove(name);
                    }
                    let installation = bridge.register_tools(&registry);
                    installed = installation.names().to_vec();
                    for (name, reason) in installation.failures() {
                        eprintln!("[plugins] tool {name}: {reason}");
                    }
                }
            }))
        }
        _ => None,
    };
    Ok(ToolSurface {
        registry,
        pipeline: request.pipeline,
        manager,
        system,
        pre_step: compaction.hook,
        mcp,
        lsp,
        office,
        bridge: request.bridge,
        bridge_owned: request.bridge_owned,
        bridge_task,
    })
}

/// Register every tool that needs no manager.
///
/// Shared with the SDK app, so both CLI profiles mount the same tool surface
/// and the same sandbox seam.
///
/// # Errors
///
/// The registration rejection message for an invalid tool schema or shell
/// configuration.
pub fn register_base_tools(
    registry: &mut ToolRegistry,
    fs: Fs,
    jobs: Arc<dsh_jobs::JobRegistry>,
    skills_root: &Path,
    skill_providers: &[Arc<dyn dsh_skill::SkillProvider>],
    shell_sandbox: &ShellSandbox,
) -> Result<(), String> {
    dsh_fs::register_tools(registry, Arc::new(fs))?;
    let mut bash = dsh_shell::BashTool::new(dsh_shell::ShellConfig::default())?;
    bash = bash.with_jobs(Arc::clone(&jobs));
    if let Some(provider) = &shell_sandbox.provider {
        bash = bash.with_sandbox_provider(Arc::clone(provider));
    }
    if let Some(policy) = &shell_sandbox.policy {
        bash = bash.with_sandbox_policy(Arc::clone(policy));
    }
    if let Some(approval) = &shell_sandbox.approval {
        bash = bash.with_escalation_approval(Arc::clone(approval));
    }
    registry.register(Arc::new(bash))?;
    registry.register(Arc::new(dsh_jobs::JobOutputTool::new(Arc::clone(&jobs))))?;
    registry.register(Arc::new(dsh_jobs::JobKillTool::new(jobs)))?;
    let skills = dsh_skill::SkillRegistry::discover(skills_root);
    for provider in skill_providers {
        let provider = Arc::clone(provider);
        drop(skills.register_provider(move |_control| provider));
    }
    registry.register(Arc::new(dsh_skill::SkillTool::new(skills)))?;
    registry.register(Arc::new(dsh_tools::TodoWriteTool::new()))?;
    dsh_goal::register_goal_tools(registry, Arc::new(dsh_goal::GoalDomain::default()))?;
    let plan_mode = Arc::new(
        dsh_plan::PlanMode::new(dsh_plan::PlanModeConfig {
            section: dsh_plan::PLAN_POLICY_SECTION.to_owned(),
        })
        .map_err(|error| error.to_string())?,
    );
    registry.register(Arc::new(dsh_plan::ExitPlanModeTool::new(plan_mode)))?;
    dsh_interaction::register_tools(registry, Arc::new(dsh_interaction::QuestionService::new()))?;
    dsh_web::register_tools(registry, dsh_web::FetchConfig::default(), None)?;
    Ok(())
}

/// Resolve the Linux CUA helper when the active profile enables the provider.
fn linux_cua_helper(bridge: Option<&Arc<PluginBridge>>) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DSH_CUA_LINUX_HELPER") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    if !cfg!(target_os = "linux") {
        return None;
    }
    let bridge = bridge?;
    let enabled = bridge
        .plugins()
        .iter()
        .any(|plugin| plugin.name == "@deepseek-ai/dsh-cua-linux" && plugin.state == "active");
    if !enabled {
        return None;
    }
    let profile = bridge.profile();
    if profile.dir.is_empty() {
        return None;
    }
    let arch = if std::env::consts::ARCH == "aarch64" {
        "linux-arm64"
    } else {
        "linux-x64"
    };
    let helper = Path::new(&profile.dir)
        .join("node_modules")
        .join("@deepseek-ai")
        .join("dsh-cua-linux")
        .join("native")
        .join("bin")
        .join(arch)
        .join("dsh-cua-linux");
    helper.is_file().then_some(helper)
}

/// The root agent's prompt with every mounted tool section appended.
fn system_prompt(
    request: &SurfaceRequest<'_>,
    team_enabled: bool,
    mcp: Option<&dsh_mcp::McpRegistry>,
    lsp_enabled: bool,
    cua_enabled: bool,
) -> String {
    let mut sections: Vec<String> = vec![request.system.clone()];
    sections.push(dsh_subagent::subagent_identity_text(
        dsh_subagent::ROOT_AGENT_NAME,
        None,
        team_enabled,
    ));
    sections.push(dsh_subagent::delegation_guidance_text(
        &["subagent", "subagent_fork"],
        DEFAULT_MAX_ACTIVE_SUBAGENTS,
    ));
    let team_policy = dsh_team::team_policy_text(team_enabled);
    if !team_policy.is_empty() {
        sections.push(team_policy.to_owned());
    }
    if lsp_enabled {
        sections.push(dsh_tool_lsp::LSP_PROMPT_TEXT.to_owned());
    }
    if cua_enabled {
        sections.push(
            "DeepSeek Harness Computer Use: observe and operate desktop applications on this machine. \
Start every conversation by calling cua_get_api_reference: it returns the complete cua API reference, \
and programs written without it guess the API wrong. Then call cua_run_code with a TypeScript program \
that uses the global cua object; use inspect(...values) to display selected text and screenshots. \
Call cua_reset to discard program state."
                .to_owned(),
        );
    }
    if let Some(mcp) = mcp {
        for server in mcp.servers() {
            let instructions = server.instructions();
            if !instructions.is_empty() {
                sections.push(instructions);
            }
        }
        if let Some(resources) = mcp.resource_servers_section() {
            sections.push(resources);
        }
    }
    sections.join("\n\n")
}

/// The composed local LSP providers and the registry their routes live in.
struct LspSurface {
    registry: Arc<LspRegistry>,
    composition: LocalLspComposition,
}

impl LspSurface {
    fn tool(&self) -> Result<dsh_tool_lsp::LspTool, String> {
        dsh_tool_lsp::LspTool::new(
            Arc::clone(&self.registry),
            dsh_tool_lsp::LspToolConfig::default(),
        )
        .map_err(|error| format!("{}: {}", error.code, error.message))
    }

    async fn dispose(&self) {
        self.composition.dispose().await;
    }
}

/// Parse the local LSP server table and compose its providers.
fn compose_lsp(text: &str) -> Result<LspSurface, String> {
    let servers = LocalLspServers::parse(text)
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    let registry = Arc::new(LspRegistry::new());
    let composition = compose_local_servers(&servers, &registry)
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    Ok(LspSurface {
        registry,
        composition,
    })
}

/// The composed Office provider and the tools it backs.
struct OfficeSurface {
    kit: Arc<OfficeKit>,
    tools: Vec<Arc<dyn dsh_tools::Tool>>,
}

impl OfficeSurface {
    async fn dispose(&self) {
        self.kit.dispose().await;
    }
}

/// Build the Office provider over the unavailable native-engine seam and its
/// three document tools.
async fn compose_office(directory: &Path, images: bool) -> Result<OfficeSurface, String> {
    let directory = if directory.as_os_str().is_empty() {
        std::env::temp_dir().join("dsh-office-kit")
    } else {
        directory.to_path_buf()
    };
    let config = OfficeKitConfig {
        output_directory: directory.clone(),
        ..OfficeKitConfig::default()
    };
    let image_mode = if images {
        DocumentImageMode::Files {
            directory: directory.join("attachments"),
        }
    } else {
        DocumentImageMode::Omit
    };
    let kit = OfficeKit::new(config, Arc::new(UnavailableEngine), |message| {
        eprintln!("[office-kit] {message}");
    })
    .await
    .map_err(|error| format!("{}: {}", error.code, error.message))?;
    let kit = Arc::new(kit);
    let tools = Arc::new(DocumentTools::new(
        Arc::clone(&kit),
        DocumentToolConfig {
            image_mode,
            ..DocumentToolConfig::default()
        },
    ));
    Ok(OfficeSurface {
        kit,
        tools: tools.tools(),
    })
}

/// Read Team mode from the environment.
///
/// Unset leaves Team disabled, which is the fail-closed default every tool
/// enforces with `TEAM_DISABLED`.
fn team_enabled_from_env() -> Result<bool, String> {
    match std::env::var(TEAM_ENV) {
        Err(std::env::VarError::NotPresent) => Ok(false),
        Err(error) => Err(format!("{TEAM_ENV}: {error}")),
        Ok(value) => parse_team_mode(Some(&value)),
    }
}

/// Parse one Team-mode selection.
fn parse_team_mode(value: Option<&str>) -> Result<bool, String> {
    parse_switch(TEAM_ENV, value)
}

fn parse_switch(name: &str, value: Option<&str>) -> Result<bool, String> {
    match value.map(str::trim) {
        None | Some("" | "0" | "off" | "false") => Ok(false),
        Some("1" | "on" | "true") => Ok(true),
        Some(other) => Err(format!(
            "{name} must be one of 0, 1, off, on, false, true (got {other:?})"
        )),
    }
}

fn parse_image_mode(value: Option<&str>) -> Result<bool, String> {
    match value.map(str::trim) {
        None | Some("" | "0" | "off" | "false" | "omit") => Ok(false),
        Some("1" | "on" | "true" | "allow") => Ok(true),
        Some(other) => Err(format!(
            "{OFFICE_IMAGES_ENV} must be one of 0, 1, off, on, false, true, omit, allow (got {other:?})"
        )),
    }
}

/// Connect the MCP servers named by [`MCP_CONFIG_ENV`], if any.
///
/// An unset variable is a true no-op. A document that cannot be parsed or
/// validated is a deployment error and aborts the run; a server that fails to
/// connect is contained the way the registry documents (`failOnStartupError`
/// decides whether that aborts the run or only reports on stderr).
async fn connect_mcp(text: Option<&str>) -> Result<Option<Arc<dsh_mcp::McpRegistry>>, String> {
    let Some(text) = text else {
        return Ok(None);
    };
    let configs = dsh_mcp::parse_server_configs_json(text)?;
    let registry = Arc::new(dsh_mcp::McpRegistry::new());
    for config in configs {
        let server_name = config.server_name.clone();
        let fail_on_startup_error = config.fail_on_startup_error;
        if let Err(error) = registry.register(config).await {
            if fail_on_startup_error {
                registry.dispose().await;
                return Err(format!("mcp-client({server_name}): {error}"));
            }
            eprintln!("dsh: mcp-client({server_name}): {error}");
        }
    }
    Ok(Some(registry))
}

/// The compaction hook and its configured window, when the deployment set one.
struct CompactionSettings {
    hook: Option<Arc<dyn PreStepHook>>,
}

/// Read the compaction deployment seam from the selection.
///
/// Resolve the compaction deployment seam from the selection.
///
/// An explicit `DSH_COMPACTION_CONTEXT_WINDOW` wins; an unset one defers to the
/// model catalog (W8.4), which knows the routed model's exact capacity. A
/// policy document is optional and parsed by `dsh-compaction`.
fn compaction_hook(
    request: &SurfaceRequest<'_>,
    selection: &SurfaceSelection,
) -> Result<CompactionSettings, String> {
    let window = match selection.compaction_window {
        Some(window) => Some(window),
        None => dsh_model_catalog::ModelCatalog::from_env()
            .map_err(|error| error.message().to_owned())?
            .context_window(request.provider, request.model),
    };
    compaction_settings(
        window,
        selection.compaction_config.as_deref(),
        Arc::clone(&request.adapter),
        request.provider,
        request.model,
    )
}

/// Resolve one explicit compaction selection.
fn compaction_settings(
    window: Option<u64>,
    policy: Option<&str>,
    adapter: Arc<dyn LlmAdapter>,
    provider: &str,
    model: &str,
) -> Result<CompactionSettings, String> {
    let Some(window) = window else {
        if policy.is_some() {
            return Err(format!(
                "{COMPACTION_CONFIG_ENV} requires {COMPACTION_CONTEXT_WINDOW_ENV}"
            ));
        }
        return Ok(CompactionSettings { hook: None });
    };
    if window == 0 {
        return Err(format!(
            "{COMPACTION_CONTEXT_WINDOW_ENV} must be a positive integer"
        ));
    }
    let config = match policy {
        None => dsh_compaction::BasicCompactionConfig::default(),
        Some(text) => {
            let value: Value = serde_json::from_str(text)
                .map_err(|error| format!("{COMPACTION_CONFIG_ENV}: invalid JSON: {error}"))?;
            dsh_compaction::config_from_json(&value).map_err(|error| error.to_string())?
        }
    };
    if config.auto == Some(false) {
        return Ok(CompactionSettings { hook: None });
    }
    // Resolve once so a bad document fails here instead of mid-turn.
    dsh_compaction::resolve_config(&config).map_err(|error| error.to_string())?;
    Ok(CompactionSettings {
        hook: Some(Arc::new(CompactionHook {
            adapter,
            config,
            capacity: dsh_compaction::ModelCapacity {
                context_window: window,
                default_max_tokens: None,
            },
            provider: provider.to_owned(),
            model: model.to_owned(),
        })),
    })
}

/// The model-driven compaction backend mounted at the loop's step boundary.
struct CompactionHook {
    adapter: Arc<dyn LlmAdapter>,
    config: dsh_compaction::BasicCompactionConfig,
    capacity: dsh_compaction::ModelCapacity,
    provider: String,
    model: String,
}

#[async_trait::async_trait]
impl PreStepHook for CompactionHook {
    async fn pre_step(&self, context: PreStepContext<'_>) -> Result<(), String> {
        let before = context.session.next_seq().get();
        let mut store = dsh_session::SessionStore::from_artifact(context.session.snapshot());
        let engine =
            dsh_compaction::BasicCompactionEngine::new(self.adapter.as_ref(), &self.config)
                .map_err(|error| error.to_string())?;
        let options = dsh_compaction::AgentOptions {
            provider: Some(self.provider.clone()),
            model: Some(self.model.clone()),
        };
        engine
            .compact_if_needed(
                &mut store,
                dsh_compaction::CompactionTrigger::Pressure,
                self.capacity,
                &options,
                Some(context.signal),
            )
            .await
            .map_err(|error| error.to_string())?;
        // Commit only when the transaction appended something, so a no-op
        // boundary never rewrites the log.
        if store.next_seq().get() != before {
            context.session.replace(store);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionStore;
    use dsh_types::SessionId;
    use serde_json::json;

    #[test]
    fn team_mode_parses_the_documented_values() {
        assert!(!parse_team_mode(None).expect("unset"));
        for disabled in ["", "0", "off", "false", " off "] {
            assert!(
                !parse_team_mode(Some(disabled)).expect(disabled),
                "{disabled}"
            );
        }
        for enabled in ["1", "on", "true"] {
            assert!(parse_team_mode(Some(enabled)).expect(enabled), "{enabled}");
        }
        assert_eq!(
            parse_team_mode(Some("yes")).unwrap_err(),
            "DSH_TEAM must be one of 0, 1, off, on, false, true (got \"yes\")"
        );
    }

    struct NoAdapter;

    #[async_trait::async_trait]
    impl dsh_llm::LlmAdapter for NoAdapter {
        fn provider(&self) -> &str {
            "none"
        }

        async fn stream(
            &self,
            _options: dsh_llm::GenerateOptions,
        ) -> Result<
            dsh_llm::BoxStream<Result<dsh_llm::StreamChunk, dsh_types::LlmFailure>>,
            dsh_types::LlmFailure,
        > {
            Err(dsh_types::LlmFailure {
                message: "not used".to_owned(),
                code: "UNUSED".to_owned(),
                status: None,
                provider_retry_after_ms: None,
                request_id: None,
                offload_images: None,
            })
        }
    }

    fn adapter() -> Arc<dyn dsh_llm::LlmAdapter> {
        Arc::new(NoAdapter)
    }

    fn error(result: Result<CompactionSettings, String>) -> String {
        match result {
            Ok(_) => panic!("expected a configuration error"),
            Err(message) => message,
        }
    }

    #[test]
    fn compaction_needs_a_window_and_validates_the_policy() {
        let unset = compaction_settings(None, None, adapter(), "p", "m").expect("unset");
        assert!(unset.hook.is_none());
        assert_eq!(
            error(compaction_settings(None, Some("{}"), adapter(), "p", "m")),
            "DSH_COMPACTION_CONFIG requires DSH_COMPACTION_CONTEXT_WINDOW"
        );
        assert_eq!(
            error(compaction_settings(Some(0), None, adapter(), "p", "m")),
            "DSH_COMPACTION_CONTEXT_WINDOW must be a positive integer"
        );
        assert!(
            compaction_settings(Some(128_000), None, adapter(), "p", "m")
                .expect("defaults")
                .hook
                .is_some()
        );
        assert_eq!(
            error(compaction_settings(
                Some(128_000),
                Some("{"),
                adapter(),
                "p",
                "m"
            )),
            "DSH_COMPACTION_CONFIG: invalid JSON: EOF while parsing an object at line 1 column 1"
        );
        assert_eq!(
            error(compaction_settings(
                Some(128_000),
                Some(r#"{"unknown":1}"#),
                adapter(),
                "p",
                "m"
            )),
            "BasicCompactionConfig: unknown key \"unknown\""
        );
        // An explicit `auto: false` disables automatic triggers.
        assert!(
            compaction_settings(
                Some(128_000),
                Some(r#"{"auto":false}"#),
                adapter(),
                "p",
                "m"
            )
            .expect("disabled")
            .hook
            .is_none()
        );
    }

    fn text_script(text: &str) -> Vec<dsh_llm::StreamChunk> {
        vec![
            dsh_llm::StreamChunk::BlockStart {
                index: 0,
                block_type: "text".to_owned(),
            },
            dsh_llm::StreamChunk::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
            dsh_llm::StreamChunk::BlockEnd {
                index: 0,
                block: serde_json::json!({"type": "text", "text": text}),
            },
            dsh_llm::StreamChunk::Usage {
                usage: dsh_types::TokenUsage::default(),
            },
            dsh_llm::StreamChunk::Finish {
                reason: dsh_types::FinishReason::Stop,
                replay_state: None,
            },
        ]
    }

    fn request(
        agent: &dsh_agent::Agent,
        adapter: Arc<dyn dsh_llm::LlmAdapter>,
    ) -> SurfaceRequest<'static> {
        let cwd = std::env::temp_dir();
        // The composed surface outlives this call, so its paths are leaked into
        // the test's process lifetime; a unit test owns that lifetime.
        let cwd: &'static std::path::Path = Box::leak(cwd.into_boxed_path());
        let skills_root = cwd.join("skills");
        let skills_root: &'static std::path::Path = Box::leak(skills_root.into_boxed_path());
        SurfaceRequest {
            adapter,
            bridge: None,
            bridge_owned: true,
            pipeline: Arc::new(ToolPipeline::default()),
            fs: Fs::new(cwd).expect("fs"),
            shell_sandbox: ShellSandbox::default(),
            jobs: Arc::new(dsh_jobs::JobRegistry::new()),
            skills_root,
            skill_providers: &[],
            cwd,
            provider: "replay",
            model: "model",
            session: agent.session.clone(),
            root_agent_id: agent.id.to_string(),
            system: "persona".to_owned(),
        }
    }

    #[tokio::test]
    async fn composes_every_manager_tool_and_a_published_registry() {
        let agent = dsh_agent::Agent::new(
            dsh_agent::AgentId::new("root"),
            SessionStore::new(dsh_session::SessionHeader::new(
                SessionId::new("root-session"),
                1,
            )),
        );
        let surface = compose_selected(
            request(
                &agent,
                Arc::new(dsh_llm_replay::ReplayAdapter::new(
                    "replay",
                    text_script("child answer"),
                )),
            ),
            SurfaceSelection::default(),
        )
        .await
        .expect("compose");
        let names = surface.registry.names();
        for expected in [
            "read",
            "bash",
            "todo_write",
            "skill",
            "get_goal",
            "exit_plan_mode",
            "ask_user_question",
            "web_fetch",
            "subagent",
            "subagent_fork",
            "list_agents",
            "send_message",
            "wait_agent",
            "interrupt_agent",
            "team_task_create",
            "team_task_list",
            "team_task_get",
            "team_task_update",
        ] {
            assert!(names.contains(&expected.to_owned()), "missing {expected}");
        }
        // Team is disabled by default, so its guidance stays out of the prompt
        // while the delegation guidance is mounted with the delegation tools.
        assert!(surface.system.starts_with("persona"));
        assert!(
            surface
                .system
                .contains("Start independent delegations with")
        );
        assert!(!surface.system.contains("Agent Teams is available"));
        assert!(surface.pre_step.is_none());

        // The slot was published, so a child delegated from this registry runs a
        // real turn over the same registry.
        let mut context = dsh_tools::ToolContext::new("call-1", std::env::temp_dir());
        context.agent_id = Some(agent.id.to_string());
        context.session = Some(agent.session.clone());
        let result = surface
            .registry
            .execute(
                dsh_tools::ToolCall::new(
                    "call-1",
                    "subagent",
                    serde_json::json!({"description": "child work", "prompt": "reply OK"}),
                ),
                &context,
                &ToolPipeline::default(),
            )
            .await;
        assert!(
            matches!(result, dsh_tools::ToolExecutionResult::Success(_)),
            "{result:?}"
        );
        let child = wait_for_child(&surface.manager, "root").await;
        assert_eq!(
            child
                .snapshot()
                .events
                .iter()
                .filter(|event| event.event_type == "assistant/message")
                .count(),
            1
        );
        surface.dispose().await;
    }

    #[tokio::test]
    async fn lsp_configuration_mounts_the_tool_and_prompt() {
        let agent = dsh_agent::Agent::new(
            dsh_agent::AgentId::new("root"),
            SessionStore::new(dsh_session::SessionHeader::new(
                SessionId::new("root-session"),
                1,
            )),
        );
        let command = std::env::current_exe()
            .expect("test executable")
            .to_string_lossy()
            .into_owned();
        let table = serde_json::json!({
            "servers": {
                "ts": {
                    "command": command,
                    "extensionToLanguage": { ".ts": "typescript" }
                }
            }
        })
        .to_string();
        let surface = compose_selected(
            request(
                &agent,
                Arc::new(dsh_llm_replay::ReplayAdapter::new(
                    "replay",
                    text_script("unused"),
                )),
            ),
            SurfaceSelection {
                lsp_config: Some(table),
                ..SurfaceSelection::default()
            },
        )
        .await
        .expect("compose");
        assert!(surface.registry.names().contains(&"lsp".to_owned()));
        assert!(surface.system.contains(dsh_tool_lsp::LSP_PROMPT_TEXT));
        surface.dispose().await;

        let error = compose_selected(
            request(
                &agent,
                Arc::new(dsh_llm_replay::ReplayAdapter::new(
                    "replay",
                    text_script("unused"),
                )),
            ),
            SurfaceSelection {
                lsp_config: Some("{\"servers\":{}}".to_owned()),
                ..SurfaceSelection::default()
            },
        )
        .await
        .err()
        .expect("an empty server table is refused");
        assert!(error.contains("at least one server"), "{error}");
    }

    #[tokio::test]
    async fn office_tools_mount_only_when_selected() {
        let agent = dsh_agent::Agent::new(
            dsh_agent::AgentId::new("root"),
            SessionStore::new(dsh_session::SessionHeader::new(
                SessionId::new("root-session"),
                1,
            )),
        );
        let adapter = || {
            Arc::new(dsh_llm_replay::ReplayAdapter::new(
                "replay",
                text_script("unused"),
            ))
        };
        let default_surface =
            compose_selected(request(&agent, adapter()), SurfaceSelection::default())
                .await
                .expect("compose");
        assert!(
            !default_surface
                .registry
                .names()
                .contains(&"document_render".to_owned())
        );
        default_surface.dispose().await;

        let directory = tempfile::tempdir().expect("temp");
        let surface = compose_selected(
            request(&agent, adapter()),
            SurfaceSelection {
                office_tools: true,
                office_output_dir: directory.path().join("office"),
                office_images: false,
                ..SurfaceSelection::default()
            },
        )
        .await
        .expect("compose office");
        for name in [
            "document_render",
            "document_convert",
            "document_recalculate",
        ] {
            assert!(
                surface.registry.names().contains(&name.to_owned()),
                "{name}"
            );
        }
        surface.dispose().await;

        let error = compose_selected(
            request(&agent, adapter()),
            SurfaceSelection {
                office_tools: true,
                office_output_dir: std::path::PathBuf::from("relative"),
                ..SurfaceSelection::default()
            },
        )
        .await
        .err()
        .expect("relative output directory");
        assert!(error.contains("absolute"), "{error}");
    }

    #[tokio::test]
    async fn ptc_mounts_run_code_when_selected() {
        let agent = dsh_agent::Agent::new(
            dsh_agent::AgentId::new("root"),
            SessionStore::new(dsh_session::SessionHeader::new(
                SessionId::new("root-session"),
                1,
            )),
        );
        let adapter = || {
            Arc::new(dsh_llm_replay::ReplayAdapter::new(
                "replay",
                text_script("unused"),
            ))
        };
        let surface = compose_selected(
            request(&agent, adapter()),
            SurfaceSelection {
                ptc: true,
                ..SurfaceSelection::default()
            },
        )
        .await
        .expect("compose ptc");
        assert!(surface.registry.names().contains(&"run_code".to_owned()));
        surface.dispose().await;
    }

    #[tokio::test]
    async fn team_tools_fail_closed_until_the_board_is_enabled() {
        let agent = dsh_agent::Agent::new(
            dsh_agent::AgentId::new("root"),
            SessionStore::new(dsh_session::SessionHeader::new(
                SessionId::new("root-session"),
                1,
            )),
        );
        let adapter = Arc::new(dsh_llm_replay::ReplayAdapter::new(
            "replay",
            text_script("unused"),
        ));
        let disabled = compose_selected(
            request(&agent, adapter.clone()),
            SurfaceSelection::default(),
        )
        .await
        .expect("compose");
        let mut context = dsh_tools::ToolContext::new("call-1", std::env::temp_dir());
        context.agent_id = Some(agent.id.to_string());
        context.session = Some(agent.session.clone());
        let call = |description: &str| {
            dsh_tools::ToolCall::new(
                "call-1",
                "team_task_create",
                serde_json::json!({"subject": "wire it", "description": description}),
            )
        };
        let failure = disabled
            .registry
            .execute(call("details"), &context, &ToolPipeline::default())
            .await;
        match failure {
            dsh_tools::ToolExecutionResult::Failure(failure) => {
                assert_eq!(failure.error.code, "TEAM_DISABLED");
            }
            other => panic!("expected a fail-closed refusal, got {other:?}"),
        }
        assert!(
            !agent
                .session
                .snapshot()
                .events
                .iter()
                .any(|event| event.event_type == "team/mode")
        );
        disabled.dispose().await;

        let enabled = compose_selected(
            request(&agent, adapter),
            SurfaceSelection {
                team_enabled: true,
                ..SurfaceSelection::default()
            },
        )
        .await
        .expect("compose");
        let success = enabled
            .registry
            .execute(call("details"), &context, &ToolPipeline::default())
            .await;
        assert!(
            matches!(success, dsh_tools::ToolExecutionResult::Success(_)),
            "{success:?}"
        );
        let events = agent.session.snapshot().events;
        assert_eq!(events[0].event_type, "team/mode");
        assert_eq!(events[0].data["enabled"], serde_json::json!(true));
        assert!(events.iter().any(|event| event.event_type == "team/task"));
        assert!(enabled.system.contains("Agent Teams is available"));
        enabled.dispose().await;
    }

    async fn wait_for_child(manager: &SubagentManager, root: &str) -> dsh_session::SessionHandle {
        for _ in 0..200 {
            let descendants = manager.list_descendants(root).expect("descendants");
            if let Some(first) = descendants.first()
                && let Some(session) = manager.child_session(&first.id)
                && session
                    .snapshot()
                    .events
                    .iter()
                    .any(|event| event.event_type == "assistant/message")
            {
                return session;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the delegated child never completed a turn");
    }

    /// One open turn whose surface is already above the compaction threshold.
    fn compactable_session() -> SessionStore {
        let mut store = SessionStore::new(dsh_session::SessionHeader::new(
            SessionId::new("compactable"),
            1,
        ));
        store
            .append("turn/start", json!({"turn": 1}), None, Vec::new())
            .expect("turn");
        store
            .append(
                "user/message",
                json!({
                    "role": "user",
                    "id": "user-1",
                    "content": [{"type": "text", "text": "x".repeat(8_000)}],
                    "source": {"kind": "user"},
                }),
                Some(dsh_session::SurfaceOp::Append),
                Vec::new(),
            )
            .expect("user");
        // A verbatim tail large enough to be retained, so the compactable range
        // is the user message alone.
        store
            .append(
                "assistant/message",
                json!({
                    "turn": 1,
                    "step": 1,
                    "stream": [],
                    "message": {
                        "role": "assistant",
                        "id": "assistant-1",
                        "content": [{"type": "text", "text": "y".repeat(1_000)}],
                        "source": {"kind": "model", "provider": "replay", "model": "model"},
                    },
                }),
                Some(dsh_session::SurfaceOp::Append),
                Vec::new(),
            )
            .expect("assistant");
        store
            .append(
                "request/header",
                json!({
                    "header": {"config": {"provider": "replay", "model": "model"}},
                    "reason": "initial",
                }),
                None,
                Vec::new(),
            )
            .expect("header");
        store
    }

    #[tokio::test]
    async fn the_boundary_hook_commits_a_compaction_through_the_session_handle() {
        let settings = compaction_settings(
            Some(1_000),
            Some(r#"{"thresholdRatio":0.5,"headroomTokens":100,"maxTokens":50,"retainRatio":0.1}"#),
            Arc::new(dsh_llm_replay::ReplayAdapter::new(
                "replay",
                text_script("summarized context"),
            )),
            "replay",
            "model",
        )
        .expect("settings");
        let hook = settings.hook.expect("installed hook");
        let session = dsh_session::SessionHandle::new(compactable_session());
        let signal = tokio_util::sync::CancellationToken::new();
        hook.pre_step(PreStepContext {
            session: &session,
            provider: "replay",
            model: "model",
            turn: 1,
            step: 2,
            signal: &signal,
        })
        .await
        .expect("boundary");
        let events = session.snapshot().events;
        for expected in ["compaction/start", "compaction/summary", "compaction/end"] {
            assert!(
                events.iter().any(|event| event.event_type == expected),
                "missing {expected}: {:?}",
                events
                    .iter()
                    .map(|event| event.event_type.as_str())
                    .collect::<Vec<_>>()
            );
        }
        // The checkpoint replaced the surface, and the shared handle kept the
        // committed log rather than a copy.
        assert!(events.iter().any(|event| {
            let source = event.data.get("source").or_else(|| {
                event
                    .data
                    .get("message")
                    .and_then(|message| message.get("source"))
            });
            source.is_some_and(dsh_compaction::is_compact_checkpoint_source)
        }));
    }

    #[tokio::test]
    async fn composes_linux_cua_tools_when_the_helper_is_configured() {
        let helper = match std::env::var_os("DSH_CUA_LINUX_HELPER") {
            Some(path) if std::path::Path::new(&path).is_file() => PathBuf::from(path),
            _ => return,
        };
        let agent = dsh_agent::Agent::new(
            dsh_agent::AgentId::new("root"),
            SessionStore::new(dsh_session::SessionHeader::new(
                SessionId::new("root-session"),
                1,
            )),
        );
        let surface = compose_selected(
            request(
                &agent,
                Arc::new(dsh_llm_replay::ReplayAdapter::new(
                    "replay",
                    text_script("ok"),
                )),
            ),
            SurfaceSelection::default(),
        )
        .await
        .expect("compose");
        let names = surface.registry.names();
        for expected in ["cua_run_code", "cua_get_api_reference", "cua_reset"] {
            assert!(names.contains(&expected.to_owned()), "missing {expected}");
        }
        assert!(surface.system.contains("cua_get_api_reference"));
        assert!(helper.is_file());
    }
}
