//! Bash execution: the executor seam, model-facing result rendering, the
//! `bash` tool, and the persistent (PTY-backed) shell tool.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod bash;
mod env;
mod executor;
mod persistent;
mod render;
mod types;

pub use bash::{BashTool, FixedSandboxPolicy, SandboxPolicyResolver, ShellConfig, resolve_workdir};
pub use env::{
    DSH_HOME_KEY, DSH_INSTALL_DIR_KEY, DSH_NODE_EXECUTABLE_KEY, DSH_PROFILE_DIR_KEY,
    DSH_PROFILE_KEY, DSH_SESSION_ID_KEY, DSH_SHELL_KEY, DshEnvConfig, ProfileFacts,
    collect_dsh_env, resolve_dsh_home,
};
pub use executor::{
    ExecutorConfig, LocalBashExecutor, MAX_TIMER_DELAY_MS, capture_config, settled_execution,
};
pub use persistent::{PersistentBashConfig, PersistentBashTool, PersistentShellRegistry};
pub use render::{
    ExitStatus, ParsedExitStatus, escalation_hint_marker, parse_exit_status, render_job_read,
    render_job_read_with_escalation, render_promoted, render_result, render_result_with_escalation,
    ring_delta, sandbox_denial_marker, sandbox_permissions_description,
};
pub use types::{
    DSH_ENV_PREFIX, Expiry, SandboxInfo, ShellExecRequest, ShellExecSpec, ShellExecution,
    ShellProcessRead, ShellProcessStatus, ShellRunResult,
};

/// Register the `bash` tool (foreground only).
///
/// # Errors
///
/// Returns the registration rejection message for an invalid configuration or
/// an unsupported schema.
pub fn register_tools(
    registry: &mut dsh_tools::ToolRegistry,
    config: ShellConfig,
) -> Result<(), String> {
    register_tools_with_jobs(registry, config, None)
}

/// Register the `bash` tool with an optional background job registry.
///
/// # Errors
///
/// Returns the registration rejection message for an invalid configuration or
/// an unsupported schema.
pub fn register_tools_with_jobs(
    registry: &mut dsh_tools::ToolRegistry,
    config: ShellConfig,
    jobs: Option<std::sync::Arc<dsh_jobs::JobRegistry>>,
) -> Result<(), String> {
    let mut tool = BashTool::new(config)?;
    if let Some(jobs) = jobs {
        tool = tool.with_jobs(jobs);
    }
    registry.register(std::sync::Arc::new(tool))
}
