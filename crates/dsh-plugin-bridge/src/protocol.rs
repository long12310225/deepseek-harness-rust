//! Wire contract shared with the Cordis sidecar (`sidecar/plugin-host`).
//!
//! Frames are newline-delimited JSON-RPC 2.0 messages. The host speaks first
//! with `initialize`; the sidecar answers requests, pushes notifications, and
//! sends its own `service/invoke` requests for Rust-hosted services. The two
//! id spaces are disjoint by type: host requests use integers, sidecar
//! requests use strings.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::collections::BTreeMap;

/// Protocol revision both sides implement.
pub const PROTOCOL_VERSION: u64 = 2;

/// Protocol name the sidecar reports in `initialize`.
pub const SERVER_NAME: &str = "@dsh-rust/plugin-host";

/// Event the sidecar emits after a completed reload (the oracle's `app-boot/config-reload`).
///
/// It closes the notification batch a reload produced: every tool, command,
/// settings, and loader-row frame that the reload changed precedes it.
pub const CONFIG_RELOAD_EVENT: &str = "app-boot/config-reload";

/// Event the sidecar emits for a changed profile file that has no module or configuration handler.
///
/// A changed plugin entry point needs Node's internal ESM loader to be replaced
/// in place; a host without `--expose-internals` reports the file this way and
/// the change applies after a restart.
pub const HMR_CHANGE_EVENT: &str = "hmr/change";

/// JSON-RPC reserved and application error codes (D-004 boundary).
pub mod codes {
    /// Invalid JSON on the wire.
    pub const PARSE_ERROR: i64 = -32700;
    /// A frame that is not a JSON-RPC request or notification.
    pub const INVALID_REQUEST: i64 = -32600;
    /// A method this revision does not have.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// Params do not match the method contract.
    pub const INVALID_PARAMS: i64 = -32602;
    /// The sidecar failed while serving a request.
    pub const INTERNAL_ERROR: i64 = -32603;
    /// A request arrived before `initialize` completed.
    pub const NOT_INITIALIZED: i64 = -32001;
    /// `initialize` was called twice.
    pub const ALREADY_INITIALIZED: i64 = -32002;
    /// The profile directory cannot be composed.
    pub const PROFILE_UNAVAILABLE: i64 = -32003;
    /// The named tool is not registered.
    pub const TOOL_NOT_FOUND: i64 = -32010;
    /// The tool body failed.
    pub const TOOL_FAILED: i64 = -32011;
    /// The capability is not implemented by this revision.
    pub const UNSUPPORTED: i64 = -32020;
    /// A plugin entry failed to load.
    pub const PLUGIN_LOAD_FAILED: i64 = -32030;
    /// The package-manager operation failed.
    pub const INSTALL_FAILED: i64 = -32040;
    /// The profile repair run failed.
    pub const REPAIR_FAILED: i64 = -32041;
    /// The host could not answer a `service/invoke`.
    pub const SERVICE_FAILED: i64 = -32050;
    /// The named command is not registered.
    pub const COMMAND_NOT_FOUND: i64 = -32060;
    /// The command handler failed.
    pub const COMMAND_FAILED: i64 = -32061;
}

/// One initialize request the host sends.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    /// Protocol revision the host speaks.
    pub protocol_version: u64,
    /// Which profile to boot.
    pub profile: ProfileRef,
    /// Rust-hosted services the sidecar should proxy onto the plugin context.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    /// Hot-reload watching, or `None` for the sidecar's own defaults.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchOptions>,
}

impl InitializeParams {
    /// Build the params for one profile.
    #[must_use]
    pub fn new(profile: ProfileRef) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            profile,
            services: Vec::new(),
            watch: None,
        }
    }
}

/// How the sidecar watches a profile for hot reload.
///
/// The defaults are the oracle's: a 2 s write-stabilization window for
/// configuration files (chokidar's `awaitWriteFinish: true`), a 100 ms
/// coalescing window for module changes, and the profile directory's modules
/// watched with `node_modules`, dot entries, `cache`, and `data` excluded.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchOptions {
    /// Whether hot reload is watched at all; `Some(false)` leaves only on-demand `plugins/reload`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Milliseconds a configuration file must stay untouched before it is read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stability_ms: Option<u64>,
    /// Milliseconds module changes are coalesced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debounce_ms: Option<u64>,
    /// Whether the profile directory's modules are watched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modules: Option<bool>,
}

/// The profile a host boots.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRef {
    /// Profile name.
    pub name: String,
    /// Harness home containing `profiles/`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Explicit profile directory, bypassing `home/profiles/<name>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Absolute overlay patch files, in application order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<String>,
}

impl ProfileRef {
    /// Reference a profile by name under one Harness home.
    #[must_use]
    pub fn named(name: impl Into<String>, home: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            home: Some(home.into()),
            dir: None,
            overlays: Vec::new(),
        }
    }

    /// Reference an explicit profile directory.
    #[must_use]
    pub fn directory(dir: impl AsRef<std::path::Path>) -> Self {
        Self {
            name: "fixture".to_owned(),
            home: None,
            dir: Some(dir.as_ref().to_string_lossy().into_owned()),
            overlays: Vec::new(),
        }
    }
}

/// One adapter row of the booted profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PatchLayer {
    /// Layer label (`<bundle>`, `profile`, `home`, `overlay`).
    pub label: String,
    /// Absolute patch file path.
    pub file: String,
    /// Patch entries the layer contributed.
    pub entries: u64,
}

/// A bundle the profile selected but could not load.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkippedBundle {
    /// Bundle package name.
    #[serde(rename = "packageName")]
    pub package_name: String,
    /// Why it was skipped.
    pub reason: String,
}

/// Facts about the profile the sidecar booted.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    /// Profile name.
    pub name: String,
    /// Absolute profile directory.
    pub dir: String,
    /// The empty root config the composition anchors at.
    #[serde(rename = "rootConfig")]
    pub root_config: String,
    /// Selected bundles, in `dsh.profile.bundles` order.
    pub bundles: Vec<String>,
    /// Installed direct dependencies and selected bundles with versions.
    #[serde(default)]
    pub installed: Vec<InstalledProfilePackage>,
    /// Exact package-version compatibility exemptions.
    #[serde(default)]
    pub exemptions: std::collections::BTreeMap<String, Vec<String>>,
    /// Bundles that contributed no layer.
    #[serde(default, rename = "skippedBundles")]
    pub skipped_bundles: Vec<SkippedBundle>,
    /// Patch layers in application order.
    pub layers: Vec<PatchLayer>,
}

/// One installed profile package as the market annotations see it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledProfilePackage {
    /// Package name.
    pub name: String,
    /// Installed version, when its manifest declares one.
    #[serde(default)]
    pub version: Option<String>,
    /// Recorded dependency spec.
    #[serde(default)]
    pub source: Option<String>,
    /// Whether `dsh.profile.bundles` selects it.
    #[serde(default)]
    pub bundle: bool,
    /// Whether the package manifest declares a `dsh` plugin/bundle block.
    #[serde(default)]
    pub plugin: bool,
}

/// Agent-facing capabilities the loaded plugins expose.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    /// Skill summaries from the sidecar's `skills` service.
    #[serde(default)]
    pub skills: Vec<Value>,
    /// Required runtime context assembled by the sidecar's `systemPrompt` service.
    #[serde(default)]
    pub runtime_context: String,
}

/// Capabilities the sidecar advertises.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Rust-hosted service proxies are available.
    pub services: bool,
    /// Event subscription and emit are available.
    pub events: bool,
    /// Tool registration and invocation are available.
    pub tools: bool,
    /// Command registration and dispatch are available.
    pub commands: bool,
    /// Settings namespaces are reported.
    pub settings: bool,
    /// Client-module manifests are reported.
    #[serde(rename = "clientModules")]
    pub client_modules: bool,
    /// Package install and uninstall are available.
    pub install: bool,
    /// Reinstalling the profile's dependencies from its manifest and lockfile is available.
    #[serde(default)]
    pub repair: bool,
    /// Profile configuration changes are watched and applied.
    #[serde(default)]
    pub watch: bool,
    /// A changed plugin entry point is replaced in place (needs Node's internal ESM loader).
    #[serde(default, rename = "hotModules")]
    pub hot_modules: bool,
}

/// One tool a plugin registered.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescriptor {
    /// Model-facing name.
    pub name: String,
    /// Model-facing description.
    pub description: String,
    /// JSON Schema for the arguments.
    pub parameters: Value,
    /// JSON Schema for the canonical output, when the plugin declared one.
    #[serde(default, rename = "outputSchema")]
    pub output_schema: Option<Value>,
    /// Plugin entry that registered it.
    #[serde(default)]
    pub plugin: String,
}

/// One command a plugin registered.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommandDescriptor {
    /// Command name without the slash.
    pub name: String,
    /// Human-readable summary.
    pub description: String,
    /// Optional input hint.
    #[serde(default)]
    pub input: Option<Value>,
    /// Plugin entry that registered it.
    #[serde(default)]
    pub plugin: String,
}

/// One settings namespace contributed by a plugin's `Config` schema.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingsNamespace {
    /// Profile entry id.
    pub ns: String,
    /// Serialized schema.
    pub schema: Value,
    /// Resolved value.
    pub value: Value,
    /// When the owner applies changes.
    pub applies: String,
    /// Monotonic revision for conflict detection.
    pub revision: u64,
}

/// One client-module row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClientModuleRow {
    /// Package name.
    pub id: String,
    /// Loader entry id.
    pub entry: String,
    /// Declared platform.
    pub platform: String,
    /// Absolute built browser artifact.
    #[serde(default)]
    pub bundle: Option<String>,
    /// Absolute package assets directory.
    #[serde(default)]
    pub assets: Option<String>,
    /// Requested client isolation mode.
    #[serde(default)]
    pub isolation: Option<String>,
    /// Package rows whose factories must arrive first.
    #[serde(default)]
    pub inject: Vec<String>,
    /// Exact non-inject module requests.
    #[serde(default)]
    pub external: Vec<String>,
    /// Stage-one prefetch mark.
    pub immediately: bool,
}

/// One loader entry's state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginRow {
    /// Entry id.
    pub id: String,
    /// Module specifier the row mounts.
    pub name: String,
    /// Lifecycle state.
    pub state: String,
    /// Resolution base of the owning tree.
    #[serde(default)]
    pub source: String,
    /// Services a pending row is waiting for.
    #[serde(default)]
    pub missing: Vec<String>,
}

/// Placement region of one structured index row.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum IndexInjectionPlacement {
    /// Immediately after the opening `<head>` tag.
    Head,
    /// Immediately after the opening `<body>` tag.
    Body,
}

/// One structured index row the sidecar's plugins contributed.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum IndexInjectionRow {
    /// Assign a JSON value to a `globalThis` property.
    Global {
        /// Property name.
        name: String,
        /// JSON value assigned to it.
        value: Value,
    },
    /// Inline classic script.
    Script {
        /// Placement region.
        placement: IndexInjectionPlacement,
        /// Script text.
        text: String,
    },
    /// External classic script.
    ScriptSrc {
        /// Placement region.
        placement: IndexInjectionPlacement,
        /// Script URL.
        src: String,
    },
    /// Advisory preload for an external classic script.
    ScriptPreload {
        /// Script URL.
        src: String,
    },
    /// A `<style>` element in the head.
    Style {
        /// Stylesheet text.
        text: String,
    },
}

/// Result of `initialize`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Negotiated revision.
    pub protocol_version: u64,
    /// Sidecar identity.
    pub server: ServerInfo,
    /// Booted profile facts.
    pub profile: ProfileInfo,
    /// Advertised capabilities.
    pub capabilities: Capabilities,
    /// Registered tools.
    pub tools: Vec<ToolDescriptor>,
    /// Registered commands.
    pub commands: Vec<CommandDescriptor>,
    /// Settings namespaces.
    pub settings: Vec<SettingsNamespace>,
    /// Client-module rows.
    #[serde(rename = "clientModules")]
    pub client_modules: Vec<ClientModuleRow>,
    /// Structured index rows plugins contributed for the served page.
    #[serde(default)]
    pub index_injections: Vec<IndexInjectionRow>,
    /// Loader entries.
    pub plugins: Vec<PluginRow>,
    /// Loopback host for plugin HTTP routes.
    #[serde(default)]
    pub web_host: Option<String>,
    /// Loopback port for plugin HTTP routes.
    #[serde(default)]
    pub web_port: Option<u16>,
    /// Non-fatal startup findings.
    pub diagnostics: Vec<String>,
}

/// Sidecar identity.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ServerInfo {
    /// Package name.
    pub name: String,
    /// Package version.
    pub version: String,
}

/// One tool registration notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ToolRegistered {
    /// The registered tool.
    pub tool: ToolDescriptor,
}

/// One tool removal notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ToolDisposed {
    /// Removed tool name.
    pub name: String,
}

/// One command registration notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct CommandRegistered {
    /// The registered command.
    pub command: CommandDescriptor,
}

/// One command removal notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CommandDisposed {
    /// Removed command name.
    pub name: String,
}

/// One plugin event notification's params.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventFrame {
    /// Event name.
    pub name: String,
    /// JSON payload.
    pub payload: Value,
    /// Sidecar wall-clock timestamp in milliseconds.
    #[serde(default)]
    pub at: Option<u64>,
}

/// One plugin failure notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct PluginFailure {
    /// Entry id.
    pub id: String,
    /// Module specifier.
    pub name: String,
    /// Lifecycle phase (`load`).
    pub phase: String,
    /// Human-readable message.
    pub message: String,
    /// Observed state.
    #[serde(default)]
    pub state: String,
}

/// One settings change notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct SettingsChanged {
    /// Entry id.
    pub ns: String,
    /// New revision.
    pub revision: u64,
}

/// One plugin inventory change notification's params.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PluginsChanged {
    /// Current rows.
    pub plugins: Vec<PluginRow>,
}

/// One package-manager invocation supplied by the host.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManager {
    /// Executable name or absolute path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Prefix arguments for an application-owned executable.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Extra environment for this operation only.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl PackageManager {
    /// Invoke `pnpm` (or `$DSH_PNPM`) from `PATH`.
    #[must_use]
    pub fn pnpm() -> Self {
        Self::default()
    }
}

/// Params of `plugins/install`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallParams {
    /// Package spec: a registry name/range, a git address, a tarball, or an absolute path.
    pub spec: String,
    /// Package-manager invocation; the sidecar defaults to `pnpm` or `$DSH_PNPM`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    /// Save the resolved registry version without a range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_exact: Option<bool>,
    /// Registry asked first, as an http(s) URL; `None` asks pnpm's own configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// Pending build scripts the caller explicitly allowed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub approved_builds: Vec<String>,
}

impl InstallParams {
    /// Build install params for one spec.
    #[must_use]
    pub fn new(spec: impl Into<String>) -> Self {
        Self {
            spec: spec.into(),
            package_manager: None,
            save_exact: None,
            registry: None,
            approved_builds: Vec::new(),
        }
    }
}

/// Params of `plugins/uninstall`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallParams {
    /// Installed package name.
    pub name: String,
    /// Package-manager invocation; the sidecar defaults to `pnpm` or `$DSH_PNPM`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    /// Registry the removal asks, through `--config.registry=<url>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

impl UninstallParams {
    /// Build uninstall params for one package.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            package_manager: None,
            registry: None,
        }
    }
}

/// Params of `plugins/repair`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairParams {
    /// Package-manager invocation; the sidecar defaults to `pnpm` or `$DSH_PNPM`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
}

/// What one install did.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    /// Installed package name.
    pub package_name: String,
    /// Executable that ran.
    pub command: String,
    /// Full argument vector, including the executable's prefix arguments.
    pub args: Vec<String>,
    /// Process exit code.
    #[serde(default)]
    pub exit_code: Option<i64>,
    /// Captured output, capped at the tail.
    #[serde(default)]
    pub output: String,
    /// Whether `output` dropped earlier bytes.
    #[serde(default)]
    pub truncated: bool,
    /// Whether a mounting row was appended to the patch file.
    #[serde(default)]
    pub row_added: bool,
    /// Bundle layer newly selected by the installation.
    #[serde(default)]
    pub bundle: Option<String>,
    /// Installed package version, when its manifest declares one.
    #[serde(default)]
    pub version: Option<String>,
    /// Packages whose install scripts this run was explicitly allowed to execute.
    #[serde(default)]
    pub approved_builds: Vec<String>,
    /// Non-fatal findings in the oracle's wording.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Direct dependency names after the installation.
    #[serde(default)]
    pub dependencies: Vec<String>,
}

/// Params for `plugins/update`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateParams {
    /// Installed package name.
    pub name: String,
    /// Spec the update installs.
    pub spec: String,
    /// Package-manager invocation; the sidecar defaults to `pnpm` or `$DSH_PNPM`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    /// Save the resolved registry version without a range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_exact: Option<bool>,
    /// Registry asked first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

impl UpdateParams {
    /// Build update params for one installed name and target spec.
    #[must_use]
    pub fn new(name: impl Into<String>, spec: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            spec: spec.into(),
            package_manager: None,
            save_exact: None,
            registry: None,
        }
    }
}

/// Params for `plugins/set-plugin-enabled`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPluginEnabledParams {
    /// Loader entry id.
    pub entry_id: String,
    /// Requested enablement.
    pub enabled: bool,
}

/// What toggling one plugin row did.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginChange {
    /// Loader entry id.
    pub entry_id: String,
    /// Requested enablement.
    pub enabled: bool,
    /// Whether the patch changed.
    pub changed: bool,
}

/// Params for `plugins/set-bundle-enabled`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBundleEnabledParams {
    /// Bundle package name.
    pub name: String,
    /// Requested selection.
    pub enabled: bool,
}

/// What toggling one bundle selection did.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleChange {
    /// Bundle package name.
    pub name: String,
    /// Requested selection.
    pub enabled: bool,
    /// Whether the manifest selection changed.
    pub changed: bool,
    /// Selected bundles after the change.
    pub bundles: Vec<String>,
}

/// Params for `plugins/versions`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionsParams {
    /// Package name.
    pub name: String,
    /// Package-manager invocation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    /// Registry asked first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

/// A package's published versions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionList {
    /// Package name.
    pub package_name: String,
    /// Published version strings.
    pub versions: Vec<String>,
    /// Registry publication times, version to ISO 8601.
    #[serde(default)]
    pub published_at: BTreeMap<String, String>,
    /// Registry dist-tags in registry order.
    #[serde(default)]
    pub dist_tags: Vec<DistTag>,
}

/// Params for `plugins/version-facts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionFactsParams {
    /// Package name.
    pub name: String,
    /// Exact published version.
    pub version: String,
    /// Package-manager invocation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    /// Registry asked first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

/// One exact version's manifest facts.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionFacts {
    /// Package name.
    pub name: String,
    /// Exact published version.
    pub version: String,
    /// The registry's `engines` object, when present.
    #[serde(default)]
    pub engines: Option<Value>,
    /// The registry's `peerDependencies` object, when present.
    #[serde(default)]
    pub peer_dependencies: Option<Value>,
    /// The registry's deprecation message, when present.
    #[serde(default)]
    pub deprecated: Option<String>,
    /// Whether the version declares a `dsh.bundle`.
    pub bundle: bool,
}

/// One registry dist-tag.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DistTag {
    /// Tag name, such as `latest`.
    pub tag: String,
    /// Version the tag points at.
    pub version: String,
}

/// What one update did.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReport {
    /// Package name.
    pub package_name: String,
    /// Saved spec before the update.
    pub from: String,
    /// Spec the update installed.
    pub to: String,
    /// The installation.
    pub install: InstallReport,
    /// The preceding removal.
    pub uninstall: UninstallReport,
}

/// What one uninstall did.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallReport {
    /// Removed package name.
    pub package_name: String,
    /// Executable that ran.
    pub command: String,
    /// Full argument vector.
    pub args: Vec<String>,
    /// Process exit code.
    #[serde(default)]
    pub exit_code: Option<i64>,
    /// Captured output, capped at the tail.
    #[serde(default)]
    pub output: String,
    /// Whether `output` dropped earlier bytes.
    #[serde(default)]
    pub truncated: bool,
    /// Mounting rows removed from the patch file.
    #[serde(default)]
    pub rows_removed: u64,
    /// Whether a bundle layer was deselected.
    #[serde(default)]
    pub bundle_deselected: bool,
    /// Direct dependency names after the removal.
    #[serde(default)]
    pub dependencies: Vec<String>,
}

/// What one repair did.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairReport {
    /// Profile directory basename.
    pub package_name: String,
    /// Executable that ran.
    pub command: String,
    /// Full argument vector.
    pub args: Vec<String>,
    /// Process exit code.
    #[serde(default)]
    pub exit_code: Option<i64>,
    /// Captured output, capped at the tail.
    #[serde(default)]
    pub output: String,
    /// Whether `output` dropped earlier bytes.
    #[serde(default)]
    pub truncated: bool,
    /// Whether the profile had a lockfile, which selects `--frozen-lockfile`.
    #[serde(default)]
    pub had_lockfile: bool,
    /// Direct dependency names after the repair.
    #[serde(default)]
    pub dependencies: Vec<String>,
    /// Selected bundle layers after the repair.
    #[serde(default)]
    pub bundles: Vec<String>,
}

/// One frame of a streaming Remote method running in the sidecar.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStreamFrame {
    /// Rust-side stream identity.
    pub stream_id: String,
    /// One business value.
    #[serde(default)]
    pub value: Option<Value>,
    /// Terminal success marker.
    #[serde(default)]
    pub done: bool,
    /// Terminal failure payload.
    #[serde(default)]
    pub error: Option<Value>,
}

/// What a plugin surface change was about.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginNotification {
    /// A streaming Remote method produced a frame.
    RemoteStream(RemoteStreamFrame),
    /// A plugin published an event.
    Event(EventFrame),
    /// A tool was registered.
    ToolRegistered(ToolRegistered),
    /// A tool was disposed.
    ToolDisposed(ToolDisposed),
    /// A command was registered.
    CommandRegistered(CommandRegistered),
    /// A command was disposed.
    CommandDisposed(CommandDisposed),
    /// A settings namespace changed.
    SettingsChanged(SettingsChanged),
    /// A plugin entry failed.
    PluginFailed(PluginFailure),
    /// The loaded plugin inventory changed.
    PluginsChanged(PluginsChanged),
    /// The sidecar process exited.
    Exited {
        /// Process exit code, when the platform reported one.
        code: Option<i32>,
    },
    /// A notification this revision does not model, kept for forward compatibility.
    Other {
        /// Method name.
        method: String,
        /// Raw params.
        params: Value,
    },
}

/// One JSON-RPC error frame.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RpcErrorFrame {
    /// Numeric code.
    pub code: i64,
    /// Human-readable message.
    pub message: String,
    /// Optional structured detail (`{code, message, reason}` for tool failures).
    #[serde(default)]
    pub data: Option<Value>,
}

/// Extract the leading number of a JSON value, when it is one.
#[must_use]
pub fn as_u64(value: &Value) -> Option<u64> {
    value.as_u64()
}
