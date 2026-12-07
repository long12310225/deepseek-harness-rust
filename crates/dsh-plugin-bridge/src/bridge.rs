//! The high-level bridge: handshake, live plugin inventory, notify-able state,
//! tool registration, event subscription, package operations, and teardown.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::client::{SidecarClient, SidecarConfig};
use crate::error::BridgeError;
use crate::preflight::{self, CompatibilityVerdict, Exemptions, PreflightError};
use crate::protocol::{
    self, ClientModuleRow, CommandDescriptor, IndexInjectionRow, InitializeParams,
    InitializeResult, InstallParams, PluginFailure, PluginNotification, PluginRow, ProfileInfo,
    ProfileRef, RemoteStreamFrame, RepairParams, RepairReport, SettingsNamespace, ToolDescriptor,
    UninstallParams, UninstallReport,
};
use crate::service::{NoServices, ServiceHost};
use crate::tool::{ToolInstallation, ToolSet};

pub use crate::protocol::{
    BundleChange, InstallReport, PackageManager, PluginChange, UpdateReport, VersionFacts,
    VersionFactsParams, VersionList,
};

/// Package-manager operations can download for minutes; the generic bridge
/// request timeout (30 s) is too short for pnpm installs and updates.
const PACKAGE_OPERATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Inventory a reload or a package operation reports.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventorySnapshot {
    /// Registered tools.
    pub tools: Vec<ToolDescriptor>,
    /// Registered commands.
    pub commands: Vec<CommandDescriptor>,
    /// Settings namespaces.
    pub settings: Vec<SettingsNamespace>,
    /// Client-module rows.
    pub client_modules: Vec<ClientModuleRow>,
    /// Loader entries.
    pub plugins: Vec<PluginRow>,
    /// Non-fatal findings.
    pub diagnostics: Vec<String>,
    /// Composition facts, present on a reload.
    #[serde(default)]
    pub profile: Option<ProfileInfo>,
}

/// The result of one package operation plus the inventory it reloaded.
#[derive(Debug, Clone)]
pub struct PackageOutcome<R> {
    /// What the package manager and the profile edits did.
    pub report: R,
    /// Inventory after the reload.
    pub snapshot: InventorySnapshot,
}

/// The inventory change one reload produced.
///
/// A reload that renamed nothing and changed no descriptor reports an empty
/// delta; the boundary event is still published, because a configuration edit
/// can change behavior without changing the wire inventory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InventoryDelta {
    /// Tools the reload registered.
    pub tools_added: Vec<ToolDescriptor>,
    /// Tools whose descriptor changed (same name, different description, schema, or plugin).
    pub tools_changed: Vec<ToolDescriptor>,
    /// Names of tools the reload disposed.
    pub tools_removed: Vec<String>,
    /// Commands the reload registered or whose descriptor changed.
    pub commands_added: Vec<CommandDescriptor>,
    /// Names of commands the reload disposed.
    pub commands_removed: Vec<String>,
    /// Settings namespaces whose generation changed.
    pub settings: Vec<SettingsNamespace>,
    /// Every loader row after the reload.
    pub plugins: Vec<PluginRow>,
    /// Ids of loader rows the reload added.
    pub plugins_added: Vec<String>,
    /// Ids of loader rows the reload removed.
    pub plugins_removed: Vec<String>,
}

impl InventoryDelta {
    /// Whether the reload changed nothing the protocol reports.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools_added.is_empty()
            && self.tools_changed.is_empty()
            && self.tools_removed.is_empty()
            && self.commands_added.is_empty()
            && self.commands_removed.is_empty()
            && self.settings.is_empty()
            && self.plugins_added.is_empty()
            && self.plugins_removed.is_empty()
    }
}

/// One reload the sidecar reported.
///
/// A watcher-driven or requested reload that applied publishes the inventory
/// change it produced. A reload the watcher contained publishes the failure
/// instead, with an empty delta: the running tree was left as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct ReloadEvent {
    /// Inventory change between the previous boundary and this one.
    pub delta: InventoryDelta,
    /// Reload failures contained since the previous boundary.
    pub failures: Vec<PluginFailure>,
}

impl ReloadEvent {
    /// Whether this event reports a contained failure rather than a change.
    #[must_use]
    pub fn is_failure(&self) -> bool {
        !self.failures.is_empty()
    }
}

/// The inventory as one reload boundary saw it.
#[derive(Debug, Clone, Default)]
struct InventoryView {
    tools: BTreeMap<String, ToolDescriptor>,
    commands: BTreeMap<String, CommandDescriptor>,
    settings: BTreeMap<String, SettingsNamespace>,
    plugins: BTreeMap<String, PluginRow>,
}

impl InventoryView {
    fn from_initialize(result: &InitializeResult) -> Self {
        let mut view = Self::default();
        for tool in &result.tools {
            view.tools.insert(tool.name.clone(), tool.clone());
        }
        for command in &result.commands {
            view.commands.insert(command.name.clone(), command.clone());
        }
        for namespace in &result.settings {
            view.settings
                .insert(namespace.ns.clone(), namespace.clone());
        }
        for row in &result.plugins {
            view.plugins.insert(row.id.clone(), row.clone());
        }
        view
    }

    fn live(tools: &ToolSet, state: &LiveState) -> Self {
        let mut view = Self::default();
        for tool in tools.descriptors() {
            view.tools.insert(tool.name.clone(), tool);
        }
        view.commands.clone_from(&state.commands);
        view.settings.clone_from(&state.settings);
        for row in &state.plugins {
            view.plugins.insert(row.id.clone(), row.clone());
        }
        view
    }

    fn delta(&self, next: &Self) -> InventoryDelta {
        let mut delta = InventoryDelta {
            plugins: next.plugins.values().cloned().collect(),
            ..InventoryDelta::default()
        };
        for (name, tool) in &next.tools {
            match self.tools.get(name) {
                None => delta.tools_added.push(tool.clone()),
                Some(previous) if previous != tool => delta.tools_changed.push(tool.clone()),
                Some(_) => {}
            }
        }
        for name in self.tools.keys() {
            if !next.tools.contains_key(name) {
                delta.tools_removed.push(name.clone());
            }
        }
        for (name, command) in &next.commands {
            if self.commands.get(name) != Some(command) {
                delta.commands_added.push(command.clone());
            }
        }
        for name in self.commands.keys() {
            if !next.commands.contains_key(name) {
                delta.commands_removed.push(name.clone());
            }
        }
        for (ns, namespace) in &next.settings {
            if self.settings.get(ns).map(|row| row.revision) != Some(namespace.revision) {
                delta.settings.push(namespace.clone());
            }
        }
        for id in next.plugins.keys() {
            if !self.plugins.contains_key(id) {
                delta.plugins_added.push(id.clone());
            }
        }
        for id in self.plugins.keys() {
            if !next.plugins.contains_key(id) {
                delta.plugins_removed.push(id.clone());
            }
        }
        delta
    }
}

/// State the pump keeps in sync from notifications.
#[derive(Debug, Default)]
struct LiveState {
    commands: BTreeMap<String, CommandDescriptor>,
    settings: BTreeMap<String, SettingsNamespace>,
    plugins: Vec<PluginRow>,
    failures: Vec<PluginFailure>,
}

impl LiveState {
    fn from_initialize(result: &InitializeResult) -> Self {
        Self {
            commands: result
                .commands
                .iter()
                .map(|row| (row.name.clone(), row.clone()))
                .collect(),
            settings: result
                .settings
                .iter()
                .map(|row| (row.ns.clone(), row.clone()))
                .collect(),
            plugins: result.plugins.clone(),
            failures: Vec::new(),
        }
    }

    fn apply(&mut self, notification: &PluginNotification) {
        match notification {
            PluginNotification::CommandRegistered(registered) => {
                self.commands
                    .insert(registered.command.name.clone(), registered.command.clone());
            }
            PluginNotification::CommandDisposed(disposed) => {
                self.commands.remove(&disposed.name);
            }
            PluginNotification::SettingsChanged(changed) => {
                if let Some(row) = self.settings.get_mut(&changed.ns) {
                    row.revision = changed.revision;
                }
            }
            PluginNotification::PluginFailed(failure) => {
                self.failures.push(failure.clone());
            }
            PluginNotification::PluginsChanged(changed) => {
                self.plugins.clone_from(&changed.plugins);
            }
            _ => {}
        }
    }
}

/// A running sidecar plus the handshake's inventory.
pub struct PluginBridge {
    client: Arc<SidecarClient>,
    tools: Arc<ToolSet>,
    state: Arc<Mutex<LiveState>>,
    result: InitializeResult,
    harness_version: String,
    reloads: broadcast::Sender<ReloadEvent>,
    remote_streams: broadcast::Sender<RemoteStreamFrame>,
    pump: Mutex<Option<JoinHandle<()>>>,
    profile_override: Mutex<Option<ProfileInfo>>,
}

impl std::fmt::Debug for PluginBridge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginBridge")
            .field("command", &self.client.command_line())
            .field("profile", &self.result.profile.name)
            .field("harness_version", &self.harness_version)
            .field("tools", &self.result.tools.len())
            .finish()
    }
}

impl PluginBridge {
    /// Spawn the sidecar, boot `profile`, and complete the handshake.
    ///
    /// # Errors
    /// Returns [`BridgeError::Spawn`], [`BridgeError::Handshake`],
    /// [`BridgeError::Tree`], or [`BridgeError::Protocol`].
    pub async fn start(config: &SidecarConfig, profile: ProfileRef) -> Result<Self, BridgeError> {
        Self::start_with_services(config, profile, Arc::new(NoServices), Vec::new()).await
    }

    /// Spawn with Rust-hosted services proxied onto the plugin context.
    ///
    /// # Errors
    /// See [`Self::start`].
    pub async fn start_with_services(
        config: &SidecarConfig,
        profile: ProfileRef,
        services: Arc<dyn ServiceHost>,
        service_names: Vec<String>,
    ) -> Result<Self, BridgeError> {
        let client = SidecarClient::spawn(config, services).await?;
        // Subscribe before the handshake so no registration notification is missed.
        let receiver = client.subscribe();
        let mut params = InitializeParams::new(profile);
        params.services = service_names;
        params.watch.clone_from(&config.watch);
        let params_value =
            serde_json::to_value(&params).map_err(|error| BridgeError::Protocol {
                message: format!("cannot serialize initialize params: {error}"),
            })?;
        let raw =
            client
                .request("initialize", params_value)
                .await
                .map_err(|error| match error {
                    BridgeError::Rpc(failure) => {
                        let (code, message, data) = (failure.code, failure.message, failure.data);
                        let diagnostics = data
                            .as_ref()
                            .and_then(|value| value.get("diagnostics"))
                            .and_then(Value::as_array)
                            .map(|rows| {
                                rows.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        if code == protocol::codes::PROFILE_UNAVAILABLE
                            || code == protocol::codes::PLUGIN_LOAD_FAILED
                        {
                            BridgeError::Tree {
                                message,
                                diagnostics,
                            }
                        } else {
                            BridgeError::Handshake {
                                message,
                                diagnostics,
                            }
                        }
                    }
                    other => other,
                })?;
        let result: InitializeResult =
            serde_json::from_value(raw).map_err(|error| BridgeError::Handshake {
                message: format!("initialize result does not match the contract: {error}"),
                diagnostics: Vec::new(),
            })?;
        if result.protocol_version != protocol::PROTOCOL_VERSION {
            return Err(BridgeError::Handshake {
                message: format!(
                    "the sidecar speaks protocol {} but this host speaks {}",
                    result.protocol_version,
                    protocol::PROTOCOL_VERSION
                ),
                diagnostics: result.diagnostics.clone(),
            });
        }
        if result.server.name != protocol::SERVER_NAME {
            return Err(BridgeError::Handshake {
                message: format!("unexpected sidecar identity {}", result.server.name),
                diagnostics: result.diagnostics.clone(),
            });
        }
        let tools = Arc::new(ToolSet::new(Arc::clone(&client), result.tools.clone()));
        let state = Arc::new(Mutex::new(LiveState::from_initialize(&result)));
        let previous = InventoryView::from_initialize(&result);
        let (reloads, _) = broadcast::channel(64);
        let (remote_streams, _) = broadcast::channel(256);
        let pump = spawn_pump(
            Arc::clone(&tools),
            Arc::clone(&state),
            previous,
            reloads.clone(),
            remote_streams.clone(),
            receiver,
        );
        Ok(Self {
            client,
            tools,
            state,
            result,
            harness_version: config.harness_version.clone(),
            reloads,
            remote_streams,
            pump: Mutex::new(Some(pump)),
            profile_override: Mutex::new(None),
        })
    }

    /// The sidecar transport, for advanced use (raw requests, stderr tail).
    #[must_use]
    pub fn client(&self) -> &Arc<SidecarClient> {
        &self.client
    }

    /// The handshake result.
    #[must_use]
    /// Loopback port of the sidecar's plugin HTTP route server.
    pub fn web_port(&self) -> Option<u16> {
        self.initialize_result().web_port
    }

    pub fn initialize_result(&self) -> &InitializeResult {
        &self.result
    }

    /// Composition facts of the booted profile.
    #[must_use]
    pub fn profile(&self) -> &ProfileInfo {
        &self.result.profile
    }

    /// The latest profile facts, refreshed after a package operation when the
    /// sidecar answered `profile/describe`.
    #[must_use]
    pub fn profile_snapshot(&self) -> ProfileInfo {
        self.profile_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| self.result.profile.clone())
    }

    /// Re-read the sidecar's composition facts after a profile write.
    ///
    /// # Errors
    ///
    /// The sidecar is not running or returned an unexpected payload.
    pub async fn refresh_profile(&self) -> Result<ProfileInfo, BridgeError> {
        let result = self.client.request("profile/describe", json!({})).await?;
        let profile = result.get("profile").cloned().unwrap_or(result);
        let profile: ProfileInfo =
            serde_json::from_value(profile).map_err(|error| BridgeError::Protocol {
                message: format!("profile/describe returned an unexpected payload: {error}"),
            })?;
        *self
            .profile_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(profile.clone());
        Ok(profile)
    }

    /// Startup findings (failed and pending entries, skipped bundles).
    #[must_use]
    pub fn diagnostics(&self) -> &[String] {
        &self.result.diagnostics
    }

    /// Plugin failures observed since the handshake.
    #[must_use]
    pub fn failures(&self) -> Vec<PluginFailure> {
        self.state
            .lock()
            .map(|state| state.failures.clone())
            .unwrap_or_default()
    }

    /// Current tool descriptors, kept live by the notification pump.
    #[must_use]
    pub fn tools(&self) -> Vec<ToolDescriptor> {
        self.tools.descriptors()
    }

    /// Current tool names.
    #[must_use]
    pub fn tool_names(&self) -> Vec<String> {
        self.tools.names()
    }

    /// Register every live sidecar tool into `registry`.
    #[must_use]
    pub fn register_tools(&self, registry: &dsh_tools::ToolRegistry) -> ToolInstallation {
        self.tools.register_into(registry)
    }

    /// Current command descriptors.
    #[must_use]
    pub fn commands(&self) -> Vec<CommandDescriptor> {
        self.state
            .lock()
            .map(|state| state.commands.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Current settings namespaces.
    #[must_use]
    pub fn settings(&self) -> Vec<SettingsNamespace> {
        self.state
            .lock()
            .map(|state| state.settings.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Current loader rows.
    #[must_use]
    pub fn plugins(&self) -> Vec<PluginRow> {
        self.state
            .lock()
            .map(|state| state.plugins.clone())
            .unwrap_or_else(|_| self.result.plugins.clone())
    }

    /// Client-module rows from the handshake.
    #[must_use]
    pub fn client_modules(&self) -> &[ClientModuleRow] {
        &self.result.client_modules
    }

    /// The official client build release from the sidecar's client-modules service.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure when the sidecar is closed.
    pub async fn client_release(&self) -> Result<Value, BridgeError> {
        self.client
            .request("client/release", serde_json::json!({}))
            .await
    }

    /// The sidecar's current `webserver/index-inject` rows.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure or when a row is not a known injection.
    pub async fn client_index_injections(&self) -> Result<Vec<IndexInjectionRow>, BridgeError> {
        let value = self
            .client
            .request("index/injections", serde_json::json!({}))
            .await?;
        serde_json::from_value(value).map_err(|error| BridgeError::Protocol {
            message: format!("index injections: {error}"),
        })
    }

    /// The official client-modules graph from the sidecar.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure when the sidecar is closed.
    pub async fn client_graph(&self) -> Result<Value, BridgeError> {
        self.client
            .request("client/graph", serde_json::json!({}))
            .await
    }

    /// One official `/plugins` asset response from the sidecar.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure when the sidecar is closed or rejects it.
    pub async fn client_asset(
        &self,
        method: &str,
        url: &str,
        if_none_match: Option<&str>,
    ) -> Result<Value, BridgeError> {
        self.client
            .request(
                "client/asset",
                serde_json::json!({
                    "method": method,
                    "url": url,
                    "ifNoneMatch": if_none_match,
                }),
            )
            .await
    }

    /// Structured index rows the plugins contributed at handshake time.
    #[must_use]
    pub fn index_injections(&self) -> &[IndexInjectionRow] {
        &self.result.index_injections
    }

    /// Invoke one unary Remote method through the sidecar's Typert gateway.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure when the sidecar is closed or the plugin's
    /// Remote method rejects the call.
    pub async fn invoke_remote(
        &self,
        namespace: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, BridgeError> {
        self.client
            .request(
                "remote/invoke",
                serde_json::json!({
                    "namespace": namespace,
                    "method": method,
                    "args": args,
                }),
            )
            .await
    }

    /// Every notification the sidecar sends from now on.
    #[must_use]
    pub fn notifications(&self) -> broadcast::Receiver<PluginNotification> {
        self.client.subscribe()
    }

    /// Streaming Remote frames from now on.
    #[must_use]
    pub fn remote_streams(&self) -> broadcast::Receiver<RemoteStreamFrame> {
        self.remote_streams.subscribe()
    }

    /// Open one streaming Remote method in the sidecar.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure when the sidecar rejects the open request.
    pub async fn open_remote_stream(
        &self,
        stream_id: &str,
        namespace: &str,
        method: &str,
        args: &Value,
    ) -> Result<(), BridgeError> {
        self.client
            .request(
                "remote/stream/open",
                serde_json::json!({
                    "streamId": stream_id,
                    "namespace": namespace,
                    "method": method,
                    "args": args,
                }),
            )
            .await
            .map(|_| ())
    }

    /// Cancel one streaming Remote method in the sidecar.
    ///
    /// # Errors
    ///
    /// Returns the bridge failure when the sidecar is closed.
    pub async fn cancel_remote_stream(&self, stream_id: &str) -> Result<(), BridgeError> {
        self.client
            .request(
                "remote/stream/cancel",
                serde_json::json!({ "streamId": stream_id }),
            )
            .await
            .map(|_| ())
    }

    /// Reloads from now on, each with the inventory change it produced.
    #[must_use]
    pub fn reloads(&self) -> ReloadStream {
        ReloadStream {
            receiver: self.reloads.subscribe(),
        }
    }

    /// Subscribe to plugin events only.
    #[must_use]
    pub fn events(&self) -> EventSubscription {
        EventSubscription {
            receiver: self.client.subscribe(),
        }
    }

    /// Call one registered tool by name.
    ///
    /// # Errors
    /// Returns [`BridgeError`] for an unknown tool, a plugin failure, a
    /// timeout, or a dead sidecar.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, BridgeError> {
        let result = self
            .client
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await?;
        Ok(result.get("value").cloned().unwrap_or(Value::Null))
    }

    /// Dispatch one slash command.
    ///
    /// # Errors
    /// Returns [`BridgeError`] for an unknown command or a handler failure.
    pub async fn execute_command(&self, name: &str, raw_input: &str) -> Result<Value, BridgeError> {
        let result = self
            .client
            .request(
                "commands/execute",
                json!({"name": name, "rawInput": raw_input}),
            )
            .await?;
        Ok(result.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Publish one event into the plugin tree.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when the sidecar is not running.
    pub async fn emit(&self, name: &str, payload: Value) -> Result<(), BridgeError> {
        self.client
            .request("events/emit", json!({"name": name, "payload": payload}))
            .await?;
        Ok(())
    }

    /// Subscribe the sidecar to plugin events.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when the sidecar is not running.
    pub async fn subscribe(&self, names: &[String]) -> Result<Vec<String>, BridgeError> {
        let result = self
            .client
            .request("events/subscribe", json!({"names": names}))
            .await?;
        Ok(subscribed(&result))
    }

    /// Drop sidecar event subscriptions.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when the sidecar is not running.
    pub async fn unsubscribe(&self, names: &[String]) -> Result<Vec<String>, BridgeError> {
        let result = self
            .client
            .request("events/unsubscribe", json!({"names": names}))
            .await?;
        Ok(subscribed(&result))
    }

    /// Re-read `settings/describe`.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when the sidecar is not running.
    pub async fn describe_settings(&self) -> Result<Vec<SettingsNamespace>, BridgeError> {
        let result = self.client.request("settings/describe", json!({})).await?;
        let rows = result
            .get("namespaces")
            .cloned()
            .unwrap_or_else(|| json!([]));
        serde_json::from_value(rows).map_err(|error| BridgeError::Protocol {
            message: format!("settings/describe returned an unexpected payload: {error}"),
        })
    }

    /// Re-read the profile files and remount the tree.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when composition or the Loader update fails.
    pub async fn reload(&self) -> Result<InventorySnapshot, BridgeError> {
        let result = self.client.request("plugins/reload", json!({})).await?;
        let snapshot = self.parse_snapshot(result)?;
        Ok(snapshot)
    }

    /// Install one plugin package into the profile and mount it.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or
    /// another [`BridgeError`] for transport and framing problems.
    pub async fn install(
        &self,
        spec: &str,
        manager: &PackageManager,
    ) -> Result<PackageOutcome<InstallReport>, BridgeError> {
        let mut request = InstallParams::new(spec);
        request.package_manager = Some(manager.clone());
        self.install_with(&request).await
    }

    /// Install with the full request: save-exact, a first registry, or the
    /// package-manager invocation.
    ///
    /// # Errors
    /// See [`Self::install`].
    pub async fn install_with(
        &self,
        request: &InstallParams,
    ) -> Result<PackageOutcome<InstallReport>, BridgeError> {
        let params = serde_json::to_value(request).map_err(serialize_error)?;
        let result = self
            .client
            .request_with_timeout("plugins/install", params, PACKAGE_OPERATION_TIMEOUT)
            .await
            .map_err(package_failure)?;
        let outcome = self.parse_package_outcome(result, "install")?;
        let _ = self.refresh_profile().await;
        Ok(outcome)
    }

    /// Uninstall one plugin package and drop the rows that mounted it.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or
    /// another [`BridgeError`] for transport and framing problems.
    pub async fn uninstall(
        &self,
        name: &str,
        manager: &PackageManager,
    ) -> Result<PackageOutcome<UninstallReport>, BridgeError> {
        let mut request = UninstallParams::new(name);
        request.package_manager = Some(manager.clone());
        self.uninstall_with(&request).await
    }

    /// Uninstall with the full request, including the registry the removal asks.
    ///
    /// # Errors
    /// See [`Self::uninstall`].
    pub async fn uninstall_with(
        &self,
        request: &UninstallParams,
    ) -> Result<PackageOutcome<UninstallReport>, BridgeError> {
        let params = serde_json::to_value(request).map_err(serialize_error)?;
        let result = self
            .client
            .request_with_timeout("plugins/uninstall", params, PACKAGE_OPERATION_TIMEOUT)
            .await
            .map_err(package_failure)?;
        let outcome = self.parse_package_outcome(result, "uninstall")?;
        let _ = self.refresh_profile().await;
        Ok(outcome)
    }

    /// Merge one settings patch into a plugin entry's config.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn update_settings(
        &self,
        ns: &str,
        patch: serde_json::Value,
    ) -> Result<serde_json::Value, BridgeError> {
        let result = self
            .client
            .request(
                "settings/update",
                serde_json::json!({"ns": ns, "patch": patch}),
            )
            .await
            .map_err(package_failure)?;
        let _ = self.refresh_settings().await;
        Ok(result)
    }

    /// Replace one plugin entry's config with a full section.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn replace_settings(
        &self,
        ns: &str,
        section: serde_json::Value,
    ) -> Result<serde_json::Value, BridgeError> {
        let result = self
            .client
            .request(
                "settings/replace",
                serde_json::json!({"ns": ns, "section": section}),
            )
            .await
            .map_err(package_failure)?;
        let _ = self.refresh_settings().await;
        Ok(result)
    }

    /// Re-read the sidecar's settings namespaces into the live state.
    ///
    /// # Errors
    ///
    /// The sidecar is not running or returned an unexpected payload.
    pub async fn refresh_settings(&self) -> Result<(), BridgeError> {
        let raw = self
            .client
            .request("settings/describe", serde_json::json!({}))
            .await?;
        let namespaces = raw.get("namespaces").cloned().unwrap_or(raw);
        let settings: Vec<crate::protocol::SettingsNamespace> = serde_json::from_value(namespaces)
            .map_err(|error| BridgeError::Protocol {
                message: format!("settings/describe returned an unexpected payload: {error}"),
            })?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.settings = settings
            .into_iter()
            .map(|namespace| (namespace.ns.clone(), namespace))
            .collect();
        Ok(())
    }

    /// Inspect one install spec before installing it.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn inspect_spec(&self, spec: &str) -> Result<serde_json::Value, BridgeError> {
        self.client
            .request("plugins/inspect", serde_json::json!({"spec": spec}))
            .await
            .map_err(package_failure)
    }

    /// Enable or disable one plugin row in the profile patch.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn set_plugin_enabled(
        &self,
        entry_id: &str,
        enabled: bool,
    ) -> Result<PackageOutcome<PluginChange>, BridgeError> {
        let params = crate::protocol::SetPluginEnabledParams {
            entry_id: entry_id.to_owned(),
            enabled,
        };
        let result = self
            .client
            .request(
                "plugins/set-plugin-enabled",
                serde_json::to_value(params).map_err(serialize_error)?,
            )
            .await
            .map_err(package_failure)?;
        self.parse_package_outcome(result, "change")
    }

    /// Read one installed bundle's detail document.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn bundle_detail(&self, name: &str) -> Result<serde_json::Value, BridgeError> {
        self.client
            .request("plugins/bundle-detail", serde_json::json!({"name": name}))
            .await
            .map_err(package_failure)
    }

    /// Select or deselect one installed bundle layer.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn set_bundle_enabled(
        &self,
        name: &str,
        enabled: bool,
    ) -> Result<PackageOutcome<BundleChange>, BridgeError> {
        let params = crate::protocol::SetBundleEnabledParams {
            name: name.to_owned(),
            enabled,
        };
        let result = self
            .client
            .request(
                "plugins/set-bundle-enabled",
                serde_json::to_value(params).map_err(serialize_error)?,
            )
            .await
            .map_err(package_failure)?;
        let outcome = self.parse_package_outcome(result, "change")?;
        let _ = self.refresh_profile().await;
        Ok(outcome)
    }

    /// List a package's published versions from the registry.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    /// Skills and required runtime context registered by the loaded plugins.
    ///
    /// # Errors
    ///
    /// Transport failures or an unexpected payload shape.
    pub async fn agent_capabilities(
        &self,
    ) -> Result<crate::protocol::AgentCapabilities, BridgeError> {
        let result = self
            .client
            .request("capabilities/list", serde_json::json!({}))
            .await?;
        serde_json::from_value(result).map_err(|error| BridgeError::Protocol {
            message: format!("capabilities/list returned an unexpected payload: {error}"),
        })
    }

    /// One complete skill body by name, or JSON `null` when no provider owns it.
    ///
    /// # Errors
    ///
    /// Transport failures.
    pub async fn skill(&self, name: &str) -> Result<Value, BridgeError> {
        self.client
            .request("capabilities/skill", serde_json::json!({ "name": name }))
            .await
    }

    pub async fn versions(
        &self,
        name: &str,
        manager: &PackageManager,
    ) -> Result<VersionList, BridgeError> {
        let request = crate::protocol::VersionsParams {
            name: name.to_owned(),
            package_manager: Some(manager.clone()),
            registry: None,
        };
        let result = self
            .client
            .request(
                "plugins/versions",
                serde_json::to_value(request).map_err(serialize_error)?,
            )
            .await
            .map_err(package_failure)?;
        serde_json::from_value(result).map_err(|error| BridgeError::Protocol {
            message: format!("plugins/versions returned an unexpected payload: {error}"),
        })
    }

    /// Read one exact version's manifest facts from the registry.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn version_facts(
        &self,
        name: &str,
        version: &str,
        manager: &PackageManager,
    ) -> Result<VersionFacts, BridgeError> {
        let request = VersionFactsParams {
            name: name.to_owned(),
            version: version.to_owned(),
            package_manager: Some(manager.clone()),
            registry: None,
        };
        let result = self
            .client
            .request(
                "plugins/version-facts",
                serde_json::to_value(request).map_err(serialize_error)?,
            )
            .await
            .map_err(package_failure)?;
        serde_json::from_value(result).map_err(|error| BridgeError::Protocol {
            message: format!("plugins/version-facts returned an unexpected payload: {error}"),
        })
    }

    /// Replace one installed package with a new spec.
    ///
    /// # Errors
    /// Returns [`BridgeError::Install`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn update(
        &self,
        name: &str,
        spec: &str,
        manager: &PackageManager,
    ) -> Result<PackageOutcome<UpdateReport>, BridgeError> {
        let mut request = crate::protocol::UpdateParams::new(name, spec);
        request.package_manager = Some(manager.clone());
        self.update_with(&request).await
    }

    /// Update with the full request, including save-exact or a registry.
    ///
    /// # Errors
    /// See [`Self::update`].
    pub async fn update_with(
        &self,
        request: &crate::protocol::UpdateParams,
    ) -> Result<PackageOutcome<UpdateReport>, BridgeError> {
        let params = serde_json::to_value(request).map_err(serialize_error)?;
        let result = self
            .client
            .request_with_timeout("plugins/update", params, PACKAGE_OPERATION_TIMEOUT)
            .await
            .map_err(package_failure)?;
        let outcome = self.parse_package_outcome(result, "update")?;
        let _ = self.refresh_profile().await;
        Ok(outcome)
    }

    /// Reinstall the profile's dependencies from its manifest and lockfile.
    ///
    /// # Errors
    /// Returns [`BridgeError::Repair`] for a coded package failure, or another
    /// [`BridgeError`] for transport and framing problems.
    pub async fn repair(
        &self,
        manager: &PackageManager,
    ) -> Result<PackageOutcome<RepairReport>, BridgeError> {
        let request = RepairParams {
            package_manager: Some(manager.clone()),
        };
        self.repair_with(&request).await
    }

    /// Repair with the full request.
    ///
    /// # Errors
    /// See [`Self::repair`].
    pub async fn repair_with(
        &self,
        request: &RepairParams,
    ) -> Result<PackageOutcome<RepairReport>, BridgeError> {
        let params = serde_json::to_value(request).map_err(serialize_error)?;
        let result = self
            .client
            .request_with_timeout("plugins/repair", params, PACKAGE_OPERATION_TIMEOUT)
            .await
            .map_err(package_failure)?;
        let outcome = self.parse_package_outcome(result, "repair")?;
        let _ = self.refresh_profile().await;
        Ok(outcome)
    }

    /// The Harness product version the compatibility preflight checks against.
    #[must_use]
    pub fn harness_version(&self) -> &str {
        &self.harness_version
    }

    /// The profile's exact-version exemptions, read from `compatibility.json`.
    #[must_use]
    pub fn version_exemptions(&self) -> Exemptions {
        preflight::read_version_exemptions(Path::new(&self.result.profile.dir))
    }

    /// Evaluate one plugin manifest against this harness version and the
    /// profile's exemptions.
    ///
    /// # Errors
    /// Returns [`PreflightError`] when the manifest's requirements cannot be
    /// read or validated, or the runtime version is not a semantic version.
    pub fn preflight(&self, manifest: &Value) -> Result<CompatibilityVerdict, PreflightError> {
        let exemptions = self.version_exemptions();
        self.preflight_with(manifest, &exemptions)
    }

    /// Evaluate one plugin manifest against an explicit exemption set.
    ///
    /// # Errors
    /// See [`Self::preflight`].
    pub fn preflight_with(
        &self,
        manifest: &Value,
        exemptions: &Exemptions,
    ) -> Result<CompatibilityVerdict, PreflightError> {
        preflight::verdict(manifest, exemptions, &self.harness_version)
    }

    /// The profile's exemption set and reader warnings.
    #[must_use]
    pub fn compatibility(&self) -> preflight::ProfileCompatibility {
        preflight::read_profile_compatibility(Path::new(&self.result.profile.dir))
    }

    /// Grant or revoke one exemption for an explicit runtime version.
    ///
    /// # Errors
    ///
    /// A non-canonical identity, a grant without risk acknowledgement, a
    /// runtime mismatch for a grant, or a compatibility file that must be
    /// repaired.
    pub fn set_version_exemption_for(
        &self,
        package_version: &str,
        runtime_version: &str,
        enabled: bool,
        accept_risk: bool,
    ) -> Result<(), PreflightError> {
        preflight::set_version_exemption(
            Path::new(&self.result.profile.dir),
            package_version,
            runtime_version,
            &self.harness_version,
            enabled,
            accept_risk,
        )
    }

    /// Grant or revoke one exact-version exemption for this harness version.
    ///
    /// # Errors
    /// Returns [`PreflightError`] for a non-canonical identity, a grant without
    /// explicit risk acknowledgement, or a compatibility file that must be
    /// repaired before it can be rewritten.
    pub fn set_version_exemption(
        &self,
        package_version: &str,
        enabled: bool,
        accept_risk: bool,
    ) -> Result<(), PreflightError> {
        preflight::set_version_exemption(
            Path::new(&self.result.profile.dir),
            package_version,
            &self.harness_version,
            &self.harness_version,
            enabled,
            accept_risk,
        )
    }

    fn parse_snapshot(&self, value: Value) -> Result<InventorySnapshot, BridgeError> {
        let snapshot: InventorySnapshot =
            serde_json::from_value(value).map_err(|error| BridgeError::Protocol {
                message: format!("inventory payload does not match the contract: {error}"),
            })?;
        self.apply_snapshot(&snapshot);
        Ok(snapshot)
    }

    fn parse_package_outcome<R>(
        &self,
        value: Value,
        key: &str,
    ) -> Result<PackageOutcome<R>, BridgeError>
    where
        R: serde::de::DeserializeOwned,
    {
        let report_value = value.get(key).cloned().unwrap_or(Value::Null);
        let snapshot = self.parse_snapshot(value)?;
        let report: R =
            serde_json::from_value(report_value).map_err(|error| BridgeError::Protocol {
                message: format!("the package operation reported no {key} report: {error}"),
            })?;
        Ok(PackageOutcome { report, snapshot })
    }

    fn apply_snapshot(&self, snapshot: &InventorySnapshot) {
        if let Some(profile) = &snapshot.profile
            && let Ok(mut current) = self.profile_override.lock()
        {
            *current = Some(profile.clone());
        }
        if let Ok(mut state) = self.state.lock() {
            state.commands = snapshot
                .commands
                .iter()
                .map(|row| (row.name.clone(), row.clone()))
                .collect();
            state.settings = snapshot
                .settings
                .iter()
                .map(|row| (row.ns.clone(), row.clone()))
                .collect();
            state.plugins.clone_from(&snapshot.plugins);
        }
        for descriptor in &snapshot.tools {
            self.tools.apply(&PluginNotification::ToolRegistered(
                protocol::ToolRegistered {
                    tool: descriptor.clone(),
                },
            ));
        }
        let live: Vec<String> = snapshot
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        for name in self.tools.names() {
            if !live.contains(&name) {
                self.tools
                    .apply(&PluginNotification::ToolDisposed(protocol::ToolDisposed {
                        name,
                    }));
            }
        }
    }

    /// Dispose the plugin tree and stop the sidecar.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when the shutdown request itself fails; the
    /// process is killed either way.
    pub async fn shutdown(&self) -> Result<Value, BridgeError> {
        let result = self.client.shutdown().await;
        if let Some(pump) = self.pump.lock().ok().and_then(|mut pump| pump.take()) {
            pump.abort();
        }
        result
    }

    /// Whether the sidecar is still running.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.client.is_alive()
    }

    /// Process exit code, once it exited.
    #[must_use]
    pub fn exit_code(&self) -> Option<i32> {
        self.client.exit_code()
    }

    /// Wait for the sidecar to exit, up to `timeout`.
    pub async fn wait_for_exit(&self, timeout: Duration) -> Option<i32> {
        self.client.wait_for_exit(timeout).await
    }

    /// Most recent sidecar stderr lines.
    pub async fn stderr_tail(&self) -> Vec<String> {
        self.client.stderr_tail().await
    }
}

fn serialize_error(error: serde_json::Error) -> BridgeError {
    BridgeError::Protocol {
        message: format!("cannot serialize the package request: {error}"),
    }
}

/// Map a coded package failure frame onto the typed package errors, keeping the
/// management code, the classified run failure, and the captured output.
fn package_failure(error: BridgeError) -> BridgeError {
    let package = match &error {
        BridgeError::Rpc(failure)
            if failure.code == protocol::codes::INSTALL_FAILED
                || failure.code == protocol::codes::REPAIR_FAILED =>
        {
            Some((failure.code, failure.message.clone(), failure.data.clone()))
        }
        _ => None,
    };
    let Some((rpc_code, message, data)) = package else {
        return error;
    };
    let data = data.as_ref();
    let output = data
        .and_then(|value| value.get("output"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let code = data
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let kind = data
        .and_then(|value| value.get("kind"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let exit_code = data
        .and_then(|value| value.get("exitCode"))
        .and_then(Value::as_i64);
    let truncated = data
        .and_then(|value| value.get("truncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pending_builds = data
        .and_then(|value| value.get("pendingBuilds"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if rpc_code == protocol::codes::REPAIR_FAILED {
        BridgeError::Repair {
            message,
            output,
            code,
            kind,
            rpc_code,
        }
    } else {
        BridgeError::Install {
            message,
            output,
            code,
            kind,
            details: Box::new(crate::error::InstallFailureDetails {
                exit_code,
                truncated,
                pending_builds,
            }),
            rpc_code,
        }
    }
}

fn subscribed(value: &Value) -> Vec<String> {
    value
        .get("subscribed")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn spawn_pump(
    tools: Arc<ToolSet>,
    state: Arc<Mutex<LiveState>>,
    mut previous: InventoryView,
    reloads: broadcast::Sender<ReloadEvent>,
    remote_streams: broadcast::Sender<RemoteStreamFrame>,
    mut receiver: broadcast::Receiver<PluginNotification>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match receiver.recv().await {
                Ok(notification) => {
                    let exited = matches!(notification, PluginNotification::Exited { .. });
                    tools.apply(&notification);
                    if let Ok(mut live) = state.lock() {
                        live.apply(&notification);
                    }
                    match &notification {
                        PluginNotification::RemoteStream(frame) => {
                            let _ = remote_streams.send(frame.clone());
                        }
                        // The sidecar emits this event last, after every frame the
                        // reload changed, so the delta is complete here.
                        PluginNotification::Event(event)
                            if event.name == protocol::CONFIG_RELOAD_EVENT =>
                        {
                            let next = state.lock().map_or_else(
                                |_| previous.clone(),
                                |live| InventoryView::live(&tools, &live),
                            );
                            let delta = previous.delta(&next);
                            previous = next;
                            let _ = reloads.send(ReloadEvent {
                                delta,
                                failures: Vec::new(),
                            });
                        }
                        // A contained reload failure: the tree kept running.
                        PluginNotification::PluginFailed(failure) if failure.phase == "reload" => {
                            let _ = reloads.send(ReloadEvent {
                                delta: InventoryDelta::default(),
                                failures: vec![failure.clone()],
                            });
                        }
                        _ => {}
                    }
                    if exited {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    })
}

/// Reload notifications, in arrival order.
///
/// A watcher-driven reload of the profile, an explicit
/// [`PluginBridge::reload`], and a package operation that remounts the tree all
/// publish here; a reload the watcher contained publishes its failure with an
/// empty delta instead.
pub struct ReloadStream {
    receiver: broadcast::Receiver<ReloadEvent>,
}

impl std::fmt::Debug for ReloadStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ReloadStream").finish()
    }
}

impl ReloadStream {
    /// Next reload.
    ///
    /// # Errors
    /// Returns [`BridgeError::Closed`] once every publisher is gone.
    pub async fn recv(&mut self) -> Result<ReloadEvent, BridgeError> {
        loop {
            match self.receiver.recv().await {
                Ok(event) => return Ok(event),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return Err(BridgeError::Closed),
            }
        }
    }
}

/// Plugin events only, in arrival order.
pub struct EventSubscription {
    receiver: broadcast::Receiver<PluginNotification>,
}

impl std::fmt::Debug for EventSubscription {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EventSubscription").finish()
    }
}

impl EventSubscription {
    /// Next plugin event.
    ///
    /// # Errors
    /// Returns [`BridgeError::Closed`] once the sidecar exited.
    pub async fn recv(&mut self) -> Result<protocol::EventFrame, BridgeError> {
        loop {
            match self.receiver.recv().await {
                Ok(PluginNotification::Event(event)) => return Ok(event),
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return Err(BridgeError::Closed),
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CommandRegistered, PluginsChanged, SettingsChanged, ToolRegistered};
    use serde_json::json;

    fn tool(name: &str, description: &str) -> ToolDescriptor {
        serde_json::from_value(json!({
            "name": name,
            "description": description,
            "parameters": {"type": "object"},
            "plugin": "include:fixture-basic",
        }))
        .expect("tool descriptor")
    }

    fn command(name: &str, description: &str) -> CommandDescriptor {
        serde_json::from_value(json!({
            "name": name,
            "description": description,
            "plugin": "include:fixture-basic",
        }))
        .expect("command descriptor")
    }

    fn row(id: &str, state: &str) -> PluginRow {
        serde_json::from_value(json!({
            "id": id,
            "name": "./plugins/basic/index.js",
            "state": state,
            "source": "file:///profile/",
        }))
        .expect("plugin row")
    }

    fn namespace(ns: &str, revision: u64) -> SettingsNamespace {
        serde_json::from_value(json!({
            "ns": ns,
            "schema": {"type": "object"},
            "value": {"greeting": "hello"},
            "applies": "live",
            "revision": revision,
        }))
        .expect("settings namespace")
    }

    #[test]
    fn the_reload_boundary_names_are_the_oracles() {
        assert_eq!(protocol::CONFIG_RELOAD_EVENT, "app-boot/config-reload");
        assert_eq!(protocol::HMR_CHANGE_EVENT, "hmr/change");
    }

    #[test]
    fn a_blocked_build_failure_keeps_pending_builds() {
        let error = BridgeError::Rpc(Box::new(crate::error::RpcFailure {
            method: "plugins/install".to_owned(),
            code: protocol::codes::INSTALL_FAILED,
            message: "package manager exited with 1".to_owned(),
            data: Some(json!({
                "code": "operation-error",
                "kind": "build-blocked",
                "exitCode": 1,
                "output": "Ignored build scripts: @larksuite/cli@1.0.97",
                "truncated": false,
                "pendingBuilds": ["@larksuite/cli@1.0.97"],
            })),
        }));
        match package_failure(error) {
            BridgeError::Install { kind, details, .. } => {
                assert_eq!(kind.as_deref(), Some("build-blocked"));
                assert_eq!(details.exit_code, Some(1));
                assert!(!details.truncated);
                assert_eq!(details.pending_builds, vec!["@larksuite/cli@1.0.97"]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_reload_delta_reports_additions_removals_and_changes() {
        let mut before = InventoryView::default();
        before
            .tools
            .insert("fixture_echo".to_owned(), tool("fixture_echo", "Echo."));
        before
            .tools
            .insert("fixture_gone".to_owned(), tool("fixture_gone", "Gone."));
        before.commands.insert(
            "fixture-cmd".to_owned(),
            command("fixture-cmd", "Echo the raw command input."),
        );
        before.plugins.insert(
            "include:fixture-basic".to_owned(),
            row("include:fixture-basic", "active"),
        );
        before.settings.insert(
            "include:fixture-basic".to_owned(),
            namespace("include:fixture-basic", 2),
        );

        let mut after = InventoryView::default();
        after.tools.insert(
            "fixture_echo".to_owned(),
            tool("fixture_echo", "Echo the arguments."),
        );
        after.tools.insert(
            "fixture_extra".to_owned(),
            tool("fixture_extra", "Reload-provided marker tool."),
        );
        after.commands.insert(
            "fixture-cmd".to_owned(),
            command("fixture-cmd", "Echo the raw command input."),
        );
        after.plugins.insert(
            "include:fixture-basic".to_owned(),
            row("include:fixture-basic", "active"),
        );
        after.plugins.insert(
            "include:fixture-extra".to_owned(),
            row("include:fixture-extra", "active"),
        );
        after.settings.insert(
            "include:fixture-basic".to_owned(),
            namespace("include:fixture-basic", 3),
        );

        let delta = before.delta(&after);
        assert_eq!(
            delta
                .tools_added
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["fixture_extra"]
        );
        assert_eq!(
            delta
                .tools_changed
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["fixture_echo"]
        );
        assert_eq!(delta.tools_removed, vec!["fixture_gone".to_owned()]);
        // An unchanged command is not a delta.
        assert!(delta.commands_added.is_empty());
        assert!(delta.commands_removed.is_empty());
        assert_eq!(
            delta
                .settings
                .iter()
                .map(|entry| (entry.ns.as_str(), entry.revision))
                .collect::<Vec<_>>(),
            vec![("include:fixture-basic", 3)]
        );
        assert_eq!(
            delta.plugins_added,
            vec!["include:fixture-extra".to_owned()]
        );
        assert!(delta.plugins_removed.is_empty());
        assert_eq!(delta.plugins.len(), 2);
        assert!(!delta.is_empty());
        assert!(
            InventoryView::default()
                .delta(&InventoryView::default())
                .is_empty()
        );
    }

    #[test]
    fn reload_notifications_fold_into_the_live_inventory() {
        let tools = ToolSet::detached();
        tools.apply(&PluginNotification::ToolRegistered(ToolRegistered {
            tool: tool("fixture_extra", "Reload-provided marker tool."),
        }));
        let mut state = LiveState::default();
        state.settings.insert(
            "include:fixture-basic".to_owned(),
            namespace("include:fixture-basic", 0),
        );
        state.apply(&PluginNotification::CommandRegistered(CommandRegistered {
            command: command("fixture-extra-cmd", "A reloaded command."),
        }));
        state.apply(&PluginNotification::SettingsChanged(SettingsChanged {
            ns: "include:fixture-basic".to_owned(),
            revision: 4,
        }));
        state.apply(&PluginNotification::PluginsChanged(PluginsChanged {
            plugins: vec![row("include:fixture-extra", "active")],
        }));

        let view = InventoryView::live(&tools, &state);
        assert_eq!(view.tools.keys().collect::<Vec<_>>(), vec!["fixture_extra"]);
        assert_eq!(
            view.commands.keys().collect::<Vec<_>>(),
            vec!["fixture-extra-cmd"]
        );
        assert_eq!(
            view.settings
                .get("include:fixture-basic")
                .map(|row| row.revision),
            Some(4)
        );
        assert_eq!(
            view.plugins.keys().collect::<Vec<_>>(),
            vec!["include:fixture-extra"]
        );
    }
}
