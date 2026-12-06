//! Server registry and connection lifecycle.
//!
//! The registry owns one connection per configured server. Registration is the
//! oracle's fleet containment point: a duplicate `serverName` is refused before
//! any process starts, while a failed connection keeps its entry (and its
//! resource name) visible with status `failed` and no tools. Failures in one
//! server never touch another server's connection or tools.

use crate::client::{McpClient, McpToolInfo, ServerCapabilities};
use crate::config::{McpServerConfig, ToolLoading};
use crate::error::{MCP_TIMEOUT, McpError};
use crate::resources::resource_servers_section;
use crate::tool::{DiscoveredTool, McpTool};
use crate::tool_loading::{McpToolLoader, on_demand_catalog};
use dsh_tools::{Tool, ToolRegistry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

/// Why the supervisor stopped automatic attempts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailedReason {
    /// The per-outage attempt budget was exhausted.
    GaveUp,
    /// The connection was lost with `reconnect.enabled: false`.
    ReconnectDisabled,
}

/// Transport closure and local cleanup, reported independently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCloseResult {
    /// Transport closure is confirmed.
    pub close_confirmed: bool,
    /// Cleanup failed or exceeded its budget.
    pub cleanup_error: Option<String>,
}

/// Runtime state of one MCP server and its current connection generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum McpServerStatus {
    /// A connection attempt is in flight.
    Connecting {
        /// Consecutive failed attempts before this one.
        attempt: u64,
    },
    /// Connected with the current tool generation.
    Connected {
        /// Registered tools in the live generation.
        #[serde(rename = "toolCount")]
        tool_count: usize,
        /// Epoch milliseconds when connect plus initial discovery completed.
        #[serde(rename = "connectedAt")]
        connected_at_ms: u64,
    },
    /// The supervisor stopped automatic attempts.
    Failed {
        /// Which stop produced this terminal state.
        reason: FailedReason,
        /// Most recent failure, when one was observed.
        #[serde(rename = "lastError")]
        last_error: Option<String>,
    },
    /// The connection was disposed.
    Closed {
        /// Closure result.
        result: McpCloseResult,
    },
}

/// One resource operation addressed to a connected server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceRequest {
    /// `resources/list`, optionally for one explicit page.
    List {
        /// Page cursor, when the caller supplied one.
        cursor: Option<String>,
    },
    /// `resources/templates/list`, optionally for one explicit page.
    TemplatesList {
        /// Page cursor, when the caller supplied one.
        cursor: Option<String>,
    },
    /// `resources/read` for one URI.
    Read {
        /// Resource URI to read.
        uri: String,
    },
}

impl ResourceRequest {
    /// The oracle operation name used in failure text.
    #[must_use]
    pub fn operation(&self) -> &'static str {
        match self {
            Self::List { .. } => "resources/list",
            Self::TemplatesList { .. } => "resources/templates/list",
            Self::Read { .. } => "resources/read",
        }
    }
}

/// Attributed server instructions for the logged system prompt.
///
/// Absent or blank instructions add no prompt text. Trailing whitespace is
/// trimmed, matching the oracle bridge.
#[must_use]
pub fn attributed_instructions(server_name: &str, raw: Option<&str>) -> String {
    let text = raw.unwrap_or_default().trim_end();
    if text.is_empty() {
        String::new()
    } else {
        format!("### MCP server: {server_name}\n\n{text}")
    }
}

/// The retirement notice for one server's instruction section.
///
/// The oracle appends this system message when a replacement connection no
/// longer supplies instructions, so the earlier text stays in history until
/// compaction.
#[must_use]
pub fn instructions_retirement(server_name: &str) -> String {
    let quoted = serde_json::to_string(server_name).unwrap_or_else(|_| "\"\"".to_owned());
    format!("The earlier instructions supplied by MCP server {quoted} no longer apply.")
}

struct ServerState {
    tools: Vec<DiscoveredTool>,
    status: McpServerStatus,
    instructions: String,
    capabilities: ServerCapabilities,
}

/// One registered MCP server and its live connection.
pub struct McpServer {
    name: String,
    config: McpServerConfig,
    client: Mutex<Option<McpClient>>,
    state: RwLock<ServerState>,
    supervisor: Mutex<Option<ReconnectSupervisor>>,
}

struct ReconnectSupervisor {
    cancel: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl McpServer {
    fn new(config: McpServerConfig) -> Self {
        Self {
            name: config.server_name.clone(),
            config,
            client: Mutex::new(None),
            supervisor: Mutex::new(None),
            state: RwLock::new(ServerState {
                tools: Vec::new(),
                status: McpServerStatus::Connecting { attempt: 0 },
                instructions: String::new(),
                capabilities: ServerCapabilities::default(),
            }),
        }
    }

    /// The configured server namespace.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The server's resolved configuration.
    #[must_use]
    pub fn config(&self) -> &McpServerConfig {
        &self.config
    }

    /// The latest status.
    #[must_use]
    pub fn status(&self) -> McpServerStatus {
        self.state_read().status.clone()
    }

    /// Whether this server currently hosts live tools.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        matches!(self.status(), McpServerStatus::Connected { .. })
    }

    /// The current tool generation.
    #[must_use]
    pub fn discovered_tools(&self) -> Vec<DiscoveredTool> {
        self.state_read().tools.clone()
    }

    /// The current generation's public tool names.
    #[must_use]
    pub fn public_tool_names(&self) -> Vec<String> {
        self.state_read()
            .tools
            .iter()
            .map(|tool| tool.public_name.clone())
            .collect()
    }

    /// Attributed server instructions (`""` when none are active).
    ///
    /// An on-demand server appends its current tool catalog, which names the
    /// `load_tools` loader the agent calls before using those tools.
    #[must_use]
    pub fn instructions(&self) -> String {
        let state = self.state_read();
        let mut text = state.instructions.clone();
        if self.config.tool_loading == ToolLoading::OnDemand {
            let catalog = on_demand_catalog(
                &self.name,
                &state.tools,
                self.config.catalog_description_max_length,
            );
            if !catalog.is_empty() {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&catalog);
            }
        }
        text
    }

    /// Capabilities the current connection advertised.
    #[must_use]
    pub fn capabilities(&self) -> ServerCapabilities {
        self.state_read().capabilities.clone()
    }

    fn state_read(&self) -> std::sync::RwLockReadGuard<'_, ServerState> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state_write(&self) -> std::sync::RwLockWriteGuard<'_, ServerState> {
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn record_failure(&self, error: &McpError) {
        let reason = if self.config.reconnect.enabled {
            FailedReason::GaveUp
        } else {
            FailedReason::ReconnectDisabled
        };
        let mut state = self.state_write();
        state.status = McpServerStatus::Failed {
            reason,
            last_error: Some(error.to_string()),
        };
    }

    async fn spawn_reconnect(self: &Arc<Self>) {
        if let Some(previous) = self.supervisor.lock().await.take() {
            previous.cancel.cancel();
            previous.task.abort();
        }
        let policy = self.config.reconnect.clone();
        if !policy.enabled {
            return;
        }
        let server = Arc::clone(self);
        let cancel = tokio_util::sync::CancellationToken::new();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let mut attempt = 0_u64;
            let mut last_error = None;
            loop {
                if attempt >= policy.max_attempts {
                    break;
                }
                let shift = u32::try_from(attempt.min(20)).unwrap_or(20);
                let delay = policy
                    .initial_delay_ms
                    .saturating_mul(1_u64 << shift)
                    .min(policy.max_delay_ms);
                tokio::select! {
                    () = task_cancel.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_millis(delay)) => {}
                }
                attempt += 1;
                server.state_write().status = McpServerStatus::Connecting { attempt };
                match server.attempt_connect().await {
                    Ok(()) => return,
                    Err(error) => last_error = Some(error),
                }
            }
            let mut state = server.state_write();
            state.status = McpServerStatus::Failed {
                reason: FailedReason::GaveUp,
                last_error: last_error.map(|error| error.to_string()),
            };
        });
        *self.supervisor.lock().await = Some(ReconnectSupervisor { cancel, task });
    }

    /// Connect and publish the initial tool generation.
    async fn connect(&self) -> Result<(), McpError> {
        self.state_write().status = McpServerStatus::Connecting { attempt: 0 };
        self.attempt_connect().await
    }

    /// One connection attempt; publishes the generation on success.
    async fn attempt_connect(&self) -> Result<(), McpError> {
        let work = async {
            let mut client = McpClient::connect(&self.config).await?;
            let instructions = attributed_instructions(&self.name, client.instructions());
            if instructions.len() > self.config.max_instruction_bytes {
                let _ = client
                    .close_with_timeout(self.config.close_timeout_ms)
                    .await;
                return Err(McpError::InstructionsTooLarge {
                    server: self.name.clone(),
                    max: self.config.max_instruction_bytes,
                });
            }
            let listing = client.list_tools().await?;
            let tools = build_generation(&self.name, listing)?;
            let capabilities = client.capabilities().clone();
            Ok::<_, McpError>((client, instructions, tools, capabilities))
        };
        let outcome = match self.config.startup_timeout_ms {
            Some(timeout_ms) => {
                match tokio::time::timeout(Duration::from_millis(timeout_ms), work).await {
                    Ok(outcome) => outcome,
                    Err(_) => Err(McpError::Local {
                        code: MCP_TIMEOUT,
                        message: format!("mcp-client({}): startup timed out", self.name),
                    }),
                }
            }
            None => work.await,
        };
        match outcome {
            Ok((client, instructions, tools, capabilities)) => {
                let tool_count = tools.len();
                *self.client.lock().await = Some(client);
                let mut state = self.state_write();
                state.tools = tools;
                state.instructions = instructions;
                state.capabilities = capabilities;
                state.status = McpServerStatus::Connected {
                    tool_count,
                    connected_at_ms: epoch_millis(),
                };
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Call one tool by its raw wire name.
    pub async fn call_tool(
        self: &Arc<Self>,
        raw_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let timeout_ms = self.config.tool_call_timeout_ms;
        let outcome = {
            let mut guard = self.client.lock().await;
            let dead = match guard.as_mut() {
                Some(client) => !client.is_alive(),
                None => return Err(McpError::disconnected(&self.name)),
            };
            if dead {
                *guard = None;
                drop(guard);
                let error = McpError::disconnected(&self.name);
                self.record_failure(&error);
                self.spawn_reconnect().await;
                return Err(error);
            }
            match guard.as_mut() {
                Some(client) => client.call_tool(raw_name, arguments, timeout_ms).await,
                None => return Err(McpError::disconnected(&self.name)),
            }
        };
        if let Err(error) = &outcome
            && error.is_transport_failure()
        {
            self.client.lock().await.take();
            self.record_failure(error);
            self.spawn_reconnect().await;
        }
        outcome
    }

    /// Run one resource operation on the current connection.
    pub async fn request_resource(
        &self,
        request: &ResourceRequest,
    ) -> Result<serde_json::Value, McpError> {
        let timeout_ms = self.config.tool_call_timeout_ms;
        let outcome = {
            let mut guard = self.client.lock().await;
            let dead = match guard.as_mut() {
                Some(client) => !client.is_alive(),
                None => return Err(McpError::disconnected(&self.name)),
            };
            if dead {
                *guard = None;
                drop(guard);
                let error = McpError::disconnected(&self.name);
                self.record_failure(&error);
                return Err(error);
            }
            let Some(client) = guard.as_mut() else {
                return Err(McpError::disconnected(&self.name));
            };
            match request {
                ResourceRequest::List { cursor } => {
                    client.list_resources(cursor.as_deref(), timeout_ms).await
                }
                ResourceRequest::TemplatesList { cursor } => {
                    client
                        .list_resource_templates(cursor.as_deref(), timeout_ms)
                        .await
                }
                ResourceRequest::Read { uri } => client.read_resource(uri, timeout_ms).await,
            }
        };
        if let Err(error) = &outcome
            && error.is_transport_failure()
        {
            self.client.lock().await.take();
            self.record_failure(error);
        }
        outcome
    }

    /// Re-fetch the tool list and swap generations.
    ///
    /// A fetch failure keeps the previous generation registered; a duplicate
    /// raw name rejects the attempted generation and closes the connection.
    pub async fn refresh_tools(&self) -> Result<usize, McpError> {
        let listing = {
            let mut guard = self.client.lock().await;
            let dead = match guard.as_mut() {
                Some(client) => !client.is_alive(),
                None => return Err(McpError::disconnected(&self.name)),
            };
            if dead {
                *guard = None;
                drop(guard);
                let error = McpError::disconnected(&self.name);
                self.record_failure(&error);
                return Err(error);
            }
            match guard.as_mut() {
                Some(client) => client.list_tools().await,
                None => return Err(McpError::disconnected(&self.name)),
            }
        };
        let listing = match listing {
            Ok(listing) => listing,
            Err(error) => {
                // A fetch failure preserves the previous generation; only a
                // transport failure ends the connection.
                if error.is_transport_failure() {
                    self.client.lock().await.take();
                    self.record_failure(&error);
                }
                return Err(error);
            }
        };
        let tools = match build_generation(&self.name, listing) {
            Ok(tools) => tools,
            Err(error) => {
                self.client.lock().await.take();
                self.record_failure(&error);
                return Err(error);
            }
        };
        let tool_count = tools.len();
        let mut state = self.state_write();
        state.tools = tools;
        state.status = McpServerStatus::Connected {
            tool_count,
            connected_at_ms: epoch_millis(),
        };
        Ok(tool_count)
    }

    /// Close the connection and withdraw the current tool generation.
    pub async fn close(&self) {
        if let Some(supervisor) = self.supervisor.lock().await.take() {
            supervisor.cancel.cancel();
            supervisor.task.abort();
        }
        let confirmed = {
            let mut client = self.client.lock().await;
            match client.as_mut() {
                Some(client) => {
                    client
                        .close_with_timeout(self.config.close_timeout_ms)
                        .await
                }
                None => true,
            }
        };
        self.client.lock().await.take();
        let mut state = self.state_write();
        state.tools.clear();
        state.status = McpServerStatus::Closed {
            result: McpCloseResult {
                close_confirmed: confirmed,
                cleanup_error: None,
            },
        };
    }
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpServer")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        if let Ok(mut client) = self.client.try_lock()
            && let Some(client) = client.as_mut()
        {
            client.kill_now();
        }
    }
}

fn build_generation(
    server_name: &str,
    listing: Vec<McpToolInfo>,
) -> Result<Vec<DiscoveredTool>, McpError> {
    let mut public_names = BTreeSet::new();
    let mut tools = Vec::with_capacity(listing.len());
    for info in listing {
        let tool = DiscoveredTool::from_info(server_name, info);
        if !public_names.insert(tool.public_name.clone()) {
            return Err(McpError::DuplicateTool {
                server: server_name.to_owned(),
                tool: tool.raw_name,
            });
        }
        tools.push(tool);
    }
    Ok(tools)
}

fn epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// The live fleet of configured MCP servers, keyed by `serverName`.
#[derive(Default)]
pub struct McpRegistry {
    servers: RwLock<BTreeMap<String, Arc<McpServer>>>,
}

impl McpRegistry {
    /// Create an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate, connect, and register one server.
    ///
    /// A duplicate `serverName` is refused before any process starts. A failed
    /// connection leaves the entry registered with status `failed` and no
    /// tools, mirroring the oracle's containment policy; the caller uses
    /// `fail_on_startup_error` to decide whether to remove it.
    pub async fn register(&self, config: McpServerConfig) -> Result<Arc<McpServer>, McpError> {
        config.validate().map_err(McpError::Config)?;
        if self
            .servers()
            .iter()
            .any(|server| server.name() == config.server_name)
        {
            return Err(duplicate_server_name(&config.server_name));
        }
        let name = config.server_name.clone();
        let server = Arc::new(McpServer::new(config));
        let outcome = server.connect().await;
        if let Err(error) = &outcome {
            server.record_failure(error);
            server.spawn_reconnect().await;
        }
        let duplicate = {
            let mut servers = self
                .servers
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if servers.contains_key(&name) {
                true
            } else {
                servers.insert(name.clone(), Arc::clone(&server));
                false
            }
        };
        if duplicate {
            server.close().await;
            return Err(duplicate_server_name(&name));
        }
        outcome.map(|()| server)
    }

    /// Close and remove one server.
    pub async fn remove(&self, name: &str) -> bool {
        let server = self
            .servers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
        match server {
            Some(server) => {
                server.close().await;
                true
            }
            None => false,
        }
    }

    /// Close every server.
    pub async fn dispose(&self) {
        let servers: Vec<Arc<McpServer>> = {
            let mut guard = self
                .servers
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard).into_values().collect()
        };
        for server in servers {
            server.close().await;
        }
    }

    /// Registered server names, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.servers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    /// Registered servers, sorted by name.
    #[must_use]
    pub fn servers(&self) -> Vec<Arc<McpServer>> {
        self.servers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Resolve one server by name.
    #[must_use]
    pub fn server(&self, name: &str) -> Option<Arc<McpServer>> {
        self.servers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    /// Every live eagerly loaded tool across every server.
    ///
    /// On-demand servers expose only their `load_tools` loader through
    /// [`McpRegistry::register_tools`]; their tools become live when the loader
    /// registers them.
    #[must_use]
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        for server in self.servers() {
            if server.config().tool_loading != ToolLoading::Eager {
                continue;
            }
            for discovered in server.discovered_tools() {
                tools.push(Arc::new(McpTool::new(Arc::clone(&server), discovered)));
            }
        }
        tools
    }

    /// Every live tool's public name.
    #[must_use]
    pub fn tool_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for server in self.servers() {
            names.extend(server.public_tool_names());
        }
        names
    }

    /// Configured server names visible to the shared resource tools.
    ///
    /// The list includes entries whose connection failed, mirroring the
    /// oracle: connection failures do not remove the shared tools or names.
    #[must_use]
    pub fn resource_server_names(&self) -> Vec<String> {
        self.names()
    }

    /// The `MCP resource servers` prompt section, or `None` with no servers.
    #[must_use]
    pub fn resource_servers_section(&self) -> Option<String> {
        resource_servers_section(&self.resource_server_names())
    }

    /// Register every discovered MCP tool.
    ///
    /// Each server's generation is all-or-nothing: a registration conflict
    /// rolls back that server's tools and reports the oracle's diagnostic.
    pub fn register_tools(&self, registry: &mut ToolRegistry) -> Result<Vec<String>, String> {
        let mut registered: Vec<String> = Vec::new();
        for server in self.servers() {
            if server.config().tool_loading == ToolLoading::OnDemand {
                let loader: Arc<dyn Tool> =
                    Arc::new(McpToolLoader::new(Arc::clone(&server), registry.clone()));
                let name = loader.name().to_owned();
                if let Err(error) = registry.register(loader) {
                    for name in &registered {
                        registry.remove(name);
                    }
                    return Err(format!(
                        "mcp-client({}): tool registration failed, no tools registered: {error}",
                        server.name()
                    ));
                }
                registered.push(name);
                continue;
            }
            let mut server_names: Vec<String> = Vec::new();
            for discovered in server.discovered_tools() {
                let tool: Arc<dyn Tool> = Arc::new(McpTool::new(Arc::clone(&server), discovered));
                let name = tool.name().to_owned();
                if let Err(error) = registry.register(Arc::clone(&tool)) {
                    let names = std::mem::take(&mut server_names);
                    for name in &names {
                        registry.remove(name);
                    }
                    return Err(format!(
                        "mcp-client({}): tool registration failed, no tools registered: {error}",
                        server.name()
                    ));
                }
                server_names.push(name);
            }
            registered.extend(server_names);
        }
        Ok(registered)
    }

    /// Register the three shared resource tools while any server is configured.
    ///
    /// The oracle offers no resource tool with no caller-visible server, so an
    /// empty registry registers nothing. A registration conflict rolls back the
    /// whole shared set.
    pub fn register_resource_tools(
        self: &Arc<Self>,
        registry: &mut ToolRegistry,
    ) -> Result<Vec<String>, String> {
        if self.resource_server_names().is_empty() {
            return Ok(Vec::new());
        }
        let mut names: Vec<String> = Vec::new();
        for tool in crate::resources::resource_tools(Arc::clone(self)) {
            let name = tool.name().to_owned();
            if let Err(error) = registry.register(tool) {
                for name in &names {
                    registry.remove(name);
                }
                return Err(format!(
                    "mcp-client: resource tool registration failed: {error}"
                ));
            }
            names.push(name);
        }
        Ok(names)
    }
}

/// Remove previously registered tools by name.
///
/// This is the dispose path for [`McpRegistry::register_tools`] and
/// [`McpRegistry::register_resource_tools`]: a registration is an effect, so
/// its owner removes exactly the names it was handed.
pub fn unregister_tools(registry: &mut ToolRegistry, names: &[String]) {
    for name in names {
        registry.remove(name);
    }
}

fn duplicate_server_name(name: &str) -> McpError {
    McpError::Config(format!(
        "mcp-client: serverName \"{name}\" is already in use by another mcp-client instance — pick a unique serverName in cordis.yml"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_are_attributed_and_trimmed() {
        assert_eq!(attributed_instructions("srv", None), "");
        assert_eq!(attributed_instructions("srv", Some("   ")), "");
        assert_eq!(
            attributed_instructions("srv", Some("Use the docs.\n\n")),
            "### MCP server: srv\n\nUse the docs."
        );
        assert_eq!(
            instructions_retirement("srv"),
            "The earlier instructions supplied by MCP server \"srv\" no longer apply."
        );
    }

    #[test]
    fn duplicate_generations_are_rejected() {
        let listing = vec![
            McpToolInfo {
                name: "dup".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({"type": "object"}),
                output_schema: None,
                task_required: false,
            },
            McpToolInfo {
                name: "dup".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({"type": "object"}),
                output_schema: None,
                task_required: false,
            },
        ];
        let error = build_generation("srv", listing).expect_err("duplicate");
        assert_eq!(
            error.to_string(),
            "mcp-client(srv): server listed tool \"dup\" more than once — invalid tool list"
        );
    }

    #[test]
    fn status_serializes_with_the_oracle_shape() {
        let status = McpServerStatus::Connected {
            tool_count: 2,
            connected_at_ms: 7,
        };
        assert_eq!(
            serde_json::to_value(status).expect("serialize"),
            serde_json::json!({"state": "connected", "toolCount": 2, "connectedAt": 7})
        );
    }
}
