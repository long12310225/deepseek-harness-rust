//! Reusable product-host composition over one Harness home and profile: settings,
//! credentials, the plugin market, the plugin-manager namespace, and a live
//! Session source backed by a host turn runner.

pub mod account;
pub mod attachments;
pub mod client_modules;
pub mod client_surfaces;
pub mod commands;
pub mod diagnostics;
pub mod file_references;
pub mod forge_panel;
mod paths;
pub mod plugin_inventory;
pub mod profile;
pub mod question_channel;
pub mod remote_fallback;
pub mod runner;
pub mod workspace;
pub mod workspace_files;
pub use dsh_agent_loop::{Inbox, InboxState, InboxTarget};
pub use workspace::{
    WorkspaceStore, attach_sessions_to_workspaces, repair_sidecar_workspace_bootstrap,
    workspace_store, workspace_store_with_documents,
};
pub use workspace_files::LiveWorkspaceFiles;
pub mod schedule;
pub mod sessions;
pub mod sidecar_skills;
pub mod skills;
pub use account::{compose_account, resolve_account_token};
pub use attachments::{
    AttachmentStore, LiveFileUploads, LiveUploadRoute, attachment_store, image_dimensions,
};
pub use client_modules::{
    BridgeClientModules, MergedClientModules, client_modules, merged_client_modules, web_row,
};
pub use client_surfaces::{
    DIRECTORY_PICKER_SURFACE, PLUGIN_MARKET_SURFACE, append_surface, directory_picker_surface,
    product_surfaces,
};
pub use commands::BridgeCommands;
pub use diagnostics::{
    CHOOSE_WORKSPACE_ENDPOINT, CLIENT_REQUIRED_NAMESPACES, default_home, status,
};
pub use file_references::LiveFileReferences;
pub use forge_panel::{CompositeRemoteFallback, ForgePanelRemotes};
pub use plugin_inventory::BridgePluginInventory;
pub use question_channel::BrowserQuestionChannel;
pub use remote_fallback::{
    BridgeBootRevision, BridgeClientAssets, BridgeIndexInjections, BridgeRemoteStreams,
    BridgeRemotes, CompositeRemoteStreams, ForgePanelStreams, index_injections,
};
pub use runner::{run_continuation, run_turn};
pub use schedule::{LiveScheduleSink, schedule_runtime, schedule_service, spawn_schedule_loop};
pub use sessions::{LiveSessions, TurnRunner, cursor_of, repair_session_store};
pub use sidecar_skills::SidecarSkills;
pub use skills::{LiveSkills, ensure_skill_directories, live_skills};

/// Resolve one credential reference from the Harness home's credentials store
/// (document, keychain, and environment layers), without exposing its value
/// elsewhere.
#[must_use]
pub fn resolve_credential(home: &std::path::Path, reference: &str) -> Option<String> {
    let reference = dsh_credentials::CredentialRef::parse(reference).ok()?;
    let config = dsh_credentials::CredentialProviderConfig {
        dsh_home: Some(home.to_path_buf()),
        ..dsh_credentials::CredentialProviderConfig::default()
    };
    let provider = dsh_credentials::LocalCredentialProvider::open(config).ok()?;
    provider
        .resolve(&reference)
        .ok()
        .flatten()
        .map(|credential| credential.value)
}

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};

use dsh_credentials::{CredentialProviderConfig, LocalCredentialProvider};
use dsh_plugin_bridge::{
    Exemptions, InstallParams, InstalledProfilePackage, PackageManager, SettingsNamespace,
};
use dsh_plugin_manager::{
    BundleMeta, InstalledPackage, ProfileSnapshot, list_bundles, with_official_install_targets,
};
use dsh_plugin_market::{
    HttpMarketFetcher, InstalledBundle, MarketConfig, PluginMarket, ProfileFacts, StaticProfile,
};
use dsh_settings::{NamespaceSpec, Schema, SettingsStore, SettingsStoreConfig};
use dsh_web::{BundleSource, InstallRequest, PluginManagerApi, SettingsHookMode};
use dsh_web::{
    CredentialStore, CredentialsApi, DEEPSEEK_SETTINGS_NS, DEFAULT_DEEPSEEK_REFERENCE, MarketApi,
    SettingsView,
};

/// The official route's settings namespace, as the adapter declares it.
/// The market's configured index sources.
pub const PLUGIN_MARKET_NS: &str = "plugin-market";

fn deepseek_schema() -> Schema {
    Schema::object([
        (
            "apiKeyEnv",
            Schema::string()
                .volatile()
                .default(serde_json::json!(DEFAULT_DEEPSEEK_REFERENCE)),
        ),
        (
            "models",
            Schema::array(Schema::string())
                .volatile()
                .default(serde_json::json!(["deepseek-chat"])),
        ),
    ])
    .volatile()
}

fn plugin_market_schema() -> Schema {
    Schema::object([(
        "indexes",
        Schema::array(Schema::string())
            .volatile()
            .default(serde_json::json!([])),
    )])
    .volatile()
}

/// Open the fixture settings store over one home directory.
///
/// # Errors
///
/// Returns the store diagnostic when the document cannot be opened.
pub fn settings_at(home: &std::path::Path) -> Result<SettingsView, String> {
    settings_with_bridge(home, &[], None)
}

/// Open the fixture settings store with the fixture namespaces plus one
/// namespace per bridge descriptor.
///
/// # Errors
///
/// The store cannot be opened, or a descriptor schema is not a standard JSON
/// Schema object.
pub fn settings_with_bridge(
    home: &std::path::Path,
    descriptors: &[SettingsNamespace],
    bridge: Option<&Arc<dsh_plugin_bridge::PluginBridge>>,
) -> Result<SettingsView, String> {
    let mut config = SettingsStoreConfig::new(home, "playwright")
        .with_namespace(NamespaceSpec::new(DEEPSEEK_SETTINGS_NS, deepseek_schema()))
        .with_namespace(NamespaceSpec::new(PLUGIN_MARKET_NS, plugin_market_schema()));
    let mut aliases = std::collections::BTreeMap::new();
    let mut known = std::collections::HashSet::from([
        DEEPSEEK_SETTINGS_NS.to_owned(),
        PLUGIN_MARKET_NS.to_owned(),
    ]);
    for descriptor in descriptors {
        // The sidecar's loader id carries an `include:` prefix; the client
        // settings namespaces use the plugin's public name (`ui-theme`,
        // `agent-loop`, ...). Seed the public name and remember the loader id
        // for write-back.
        let public_ns = descriptor
            .ns
            .strip_prefix("include:")
            .unwrap_or(&descriptor.ns)
            .to_owned();
        if !known.insert(public_ns.clone()) {
            continue;
        }
        aliases.insert(public_ns.clone(), descriptor.ns.clone());
        let mut value = descriptor.value.clone();
        if cfg!(target_os = "linux")
            && public_ns == "ui-theme"
            && let Some(object) = value.as_object_mut()
        {
            let empty = object
                .get("terminalFontFamily")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty);
            if empty {
                object.insert("terminalFontFamily".to_owned(), json!("monospace"));
            }
        }
        let mut spec = NamespaceSpec::from_standard(public_ns, &descriptor.schema, value)?;
        if descriptor.applies == "live" {
            spec.schema = spec.schema.volatile();
        }
        config = config.with_namespace(spec);
    }
    let store =
        SettingsStore::open(config).map_err(|error| format!("cannot open settings: {error}"))?;
    let view = SettingsView::with_store(Arc::new(Mutex::new(store)));
    let Some(bridge) = bridge else {
        return Ok(view);
    };
    let bridge = Arc::clone(bridge);
    let aliases = Arc::new(aliases);
    Ok(view.with_write_hook(Arc::new(
        move |ns: &str, mode: SettingsHookMode, value: &Value| {
            let Some(target) = aliases.get(ns).cloned() else {
                return;
            };
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let bridge = Arc::clone(&bridge);
            let ns = target;
            let value = value.clone();
            handle.spawn(async move {
                match mode {
                    SettingsHookMode::Update => {
                        let _ = bridge.update_settings(&ns, value).await;
                    }
                    SettingsHookMode::Replace => {
                        let _ = bridge.replace_settings(&ns, value).await;
                    }
                }
            });
        },
    )))
}

/// The fixture index body the market e2e serves deterministically.
pub const MARKET_FIXTURE_BODY: &str = r#"{
  "format": 1,
  "title": "Fixture market",
  "plugins": [
    {"name": "dsh-a", "versions": [{"version": "1.0.0", "publishTimestamp": 10, "source": {"type": "npm"}}]},
    {"name": "dsh-b", "versions": [{"version": "2.0.0", "publishTimestamp": 20, "source": {"type": "npm"}}]}
  ]
}"#;

struct StaticBodyFetcher(&'static [u8]);

#[async_trait::async_trait]
impl dsh_plugin_market::MarketFetcher for StaticBodyFetcher {
    async fn fetch(
        &self,
        _url: &str,
        _timeout_ms: u64,
        _max_bytes: usize,
        _cancellation: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Vec<u8>, String> {
        Ok(self.0.to_vec())
    }
}

/// Mount the market over a static fixture index (e2e only).
///
/// # Errors
///
/// The settings view cannot encode the namespace.
pub fn market_fixture(settings: SettingsView) -> Result<MarketApi, String> {
    let service = dsh_plugin_market::PluginMarket::new(
        dsh_plugin_market::MarketConfig::default()
            .with_indexes(["http://127.0.0.1/fixture/index.json"]),
        Arc::new(StaticBodyFetcher(MARKET_FIXTURE_BODY.as_bytes())),
        Arc::new(dsh_plugin_market::StaticProfile::default()),
    );
    Ok(MarketApi::with_market(Arc::new(service)).with_settings(settings, PLUGIN_MARKET_NS))
}

/// Mount the plugin market over the fixture profile with no configured indexes.
///
/// # Errors
///
/// The HTTP client could not be constructed.
pub fn market(settings: SettingsView) -> Result<MarketApi, String> {
    market_with_profile(settings, Arc::new(StaticProfile::default()))
}

/// Mount the market over explicit profile facts.
///
/// # Errors
///
/// The HTTP client could not be constructed.
pub fn market_with_profile(
    settings: SettingsView,
    profile: Arc<dyn ProfileFacts>,
) -> Result<MarketApi, String> {
    let fetcher = HttpMarketFetcher::new()?;
    let indexes = settings
        .user_section(PLUGIN_MARKET_NS)
        .and_then(|section| section.get("indexes").cloned())
        .and_then(|indexes| indexes.as_array().cloned())
        .map(|indexes| {
            indexes
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let service = PluginMarket::new(
        MarketConfig::default().with_indexes(indexes),
        Arc::new(fetcher),
        profile,
    );
    Ok(MarketApi::with_market(Arc::new(service)).with_settings(settings, PLUGIN_MARKET_NS))
}

/// Profile facts seeded from the sidecar's selected bundle names.
pub struct BridgeProfile {
    bundles: Vec<InstalledBundle>,
    exemptions: Exemptions,
    runtime_version: String,
}

impl BridgeProfile {
    /// Build annotations from the sidecar's installed-package rows.
    #[must_use]
    pub fn from_installed(
        installed: &[InstalledProfilePackage],
        exemptions: Exemptions,
        runtime_version: impl Into<String>,
    ) -> Self {
        Self {
            exemptions,
            runtime_version: runtime_version.into(),
            bundles: installed_bundles(installed),
        }
    }
}

/// Annotations read from the live bridge on every market query, so an install
/// or removal performed by the plugin manager is reflected without a restart.
pub struct LiveBridgeProfile {
    bridge: Arc<dsh_plugin_bridge::PluginBridge>,
}

impl LiveBridgeProfile {
    /// Track one running bridge.
    #[must_use]
    pub fn new(bridge: Arc<dsh_plugin_bridge::PluginBridge>) -> Self {
        Self { bridge }
    }
}

impl ProfileFacts for LiveBridgeProfile {
    fn bundles(&self) -> Vec<InstalledBundle> {
        installed_bundles(&self.bridge.profile_snapshot().installed)
    }

    fn exemptions(&self) -> Exemptions {
        self.bridge.profile_snapshot().exemptions.clone()
    }

    fn runtime_version(&self) -> String {
        self.bridge.harness_version().to_owned()
    }
}

fn installed_bundles(installed: &[InstalledProfilePackage]) -> Vec<InstalledBundle> {
    installed
        .iter()
        .filter(|entry| entry.plugin || entry.bundle)
        .map(|entry| InstalledBundle {
            name: entry.name.clone(),
            version: entry.version.clone(),
            installed: true,
            availability: Some(
                if entry.bundle {
                    "installation"
                } else {
                    "profile"
                }
                .to_owned(),
            ),
            update: entry.source.as_deref().map(|source| {
                if source.starts_with("git+")
                    || source.starts_with("github:")
                    || source.starts_with("gitlab:")
                    || source.starts_with("bitbucket:")
                    || source.starts_with("http://")
                    || source.starts_with("https://")
                {
                    "git"
                } else {
                    "registry"
                }
                .to_owned()
            }),
            source: entry.source.clone(),
        })
        .collect()
}

impl ProfileFacts for BridgeProfile {
    fn bundles(&self) -> Vec<InstalledBundle> {
        self.bundles.clone()
    }

    fn exemptions(&self) -> Exemptions {
        self.exemptions.clone()
    }

    fn runtime_version(&self) -> String {
        self.runtime_version.clone()
    }
}

/// The `pluginManager` namespace over the sidecar's installed profile rows.
pub fn plugin_manager(bridge: Option<&Arc<dsh_plugin_bridge::PluginBridge>>) -> PluginManagerApi {
    match bridge {
        Some(bridge) => PluginManagerApi::with_source(Arc::new(BridgeBundleSource {
            bridge: Arc::clone(bridge),
        })),
        None => PluginManagerApi::unavailable(),
    }
}

struct BridgeBundleSource {
    bridge: Arc<dsh_plugin_bridge::PluginBridge>,
}

#[async_trait]
impl BundleSource for BridgeBundleSource {
    async fn list(&self) -> Result<Value, String> {
        let snapshot = profile_snapshot(&self.bridge.profile_snapshot().installed);
        let mut bundles = with_official_install_targets(
            list_bundles(&snapshot, &dsh_plugin_manager::official::listing_context()),
            crate::profile::PRODUCT_VERSION,
        );
        let profile = self.bridge.profile();
        let files = dsh_plugin_detail::local_files(&profile.dir, &profile.name);
        for bundle in &mut bundles {
            if bundle.meta.is_none() && bundle.availability != "missing" {
                bundle.meta =
                    installed_plugin_meta(&files, &format!("node_modules/{}", bundle.name)).await;
            }
        }
        serde_json::to_value(bundles).map_err(|error| error.to_string())
    }

    async fn installed(&self, name: &str) -> Result<Option<String>, String> {
        Ok(profile_snapshot(&self.bridge.profile_snapshot().installed)
            .installed
            .get(name)
            .and_then(|package| package.version.clone()))
    }

    async fn versions(&self, name: &str) -> Result<dsh_web::VersionListing, String> {
        self.bridge
            .versions(name, &PackageManager::pnpm())
            .await
            .map(|list| dsh_web::VersionListing {
                versions: list.versions,
                published_at: list.published_at,
                dist_tags: list
                    .dist_tags
                    .into_iter()
                    .map(|tag| (tag.tag, tag.version))
                    .collect(),
            })
            .map_err(|error| error.to_string())
    }

    async fn version_facts(
        &self,
        name: &str,
        version: &str,
    ) -> Result<dsh_web::VersionFacts, String> {
        let facts = self
            .bridge
            .version_facts(name, version, &PackageManager::pnpm())
            .await
            .map_err(|error| error.to_string())?;
        let mut manifest = serde_json::json!({
            "name": facts.name,
            "version": facts.version,
        });
        let object = manifest.as_object_mut().expect("object");
        if let Some(engines) = facts.engines {
            object.insert("engines".to_owned(), engines);
        }
        if let Some(peers) = facts.peer_dependencies {
            object.insert("peerDependencies".to_owned(), peers);
        }
        let issue = dsh_plugin_bridge::preflight::evaluate(
            &manifest,
            &self.bridge.version_exemptions(),
            self.bridge.harness_version(),
        )
        .map_err(|error| error.to_string())?;
        let incompatible = issue.filter(|issue| !issue.exempted).map(|issue| {
            serde_json::json!({
                "name": issue.name,
                "version": issue.version,
                "runtimeVersion": issue.runtime_version,
                "requirements": issue.requirements,
            })
        });
        Ok(dsh_web::VersionFacts {
            bundle: facts.bundle,
            deprecated: facts.deprecated,
            incompatible,
        })
    }

    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<Value, String> {
        let change = match self.bridge.set_bundle_enabled(name, enabled).await {
            Ok(outcome) => outcome.report,
            Err(error) if enabled && error.to_string().contains("is not installed") => {
                // Optional bundles shipped by the current installation may be
                // absent from a profile created by an older installation. Add
                // that exact bundle on demand, then select it.
                let spec = format!("{name}@{}", crate::profile::PRODUCT_VERSION);
                let request = dsh_web::InstallRequest {
                    enabled: true,
                    save_exact: true,
                    registry: None,
                    approved_builds: Vec::new(),
                };
                self.install(&spec, &request).await?;
                let mut report = self
                    .bridge
                    .set_bundle_enabled(name, true)
                    .await
                    .map_err(|error| error.to_string())?
                    .report;
                report.changed = true;
                report
            }
            Err(error) => return Err(error.to_string()),
        };
        let mut result = json!({
            "changed": change.changed,
            "application": "applied",
            "stage": "enable",
            "target": name,
            "enabled": enabled,
        });
        if enabled {
            result["bundle"] = json!(name);
            result["version"] = json!(crate::profile::PRODUCT_VERSION);
        }
        Ok(result)
    }

    async fn plugins(&self) -> Result<Value, String> {
        let plugins: Vec<Value> = self
            .bridge
            .plugins()
            .into_iter()
            .map(|row| {
                let enabled = row.state != "disabled" && row.state != "disposed";
                let fiber_phase = match row.state.as_str() {
                    "active" | "loading" | "unloading" | "failed" => row.state.as_str(),
                    _ => "pending",
                };
                json!({
                    "entryId": row.id,
                    "moduleName": row.name,
                    "enabled": enabled,
                    "fiberPhase": fiber_phase,
                    "patchId": row.id,
                })
            })
            .collect();
        Ok(Value::Array(plugins))
    }

    async fn version_exemptions(&self) -> Result<Value, String> {
        let compatibility = self.bridge.compatibility();
        Ok(json!({
            "exemptions": compatibility.exemptions,
            "warnings": compatibility.warnings,
        }))
    }

    async fn set_version_exemption(
        &self,
        package_version: &str,
        runtime_version: &str,
        enabled: bool,
        accept_risk: bool,
    ) -> Result<Value, String> {
        self.bridge
            .set_version_exemption_for(package_version, runtime_version, enabled, accept_risk)
            .map_err(|error| error.message)?;
        Ok(json!({
            "changed": true,
            "application": "applied",
            "stage": "enable",
            "target": package_version,
            "enabled": enabled,
        }))
    }

    async fn inspect(&self, spec: &str) -> Result<Value, String> {
        self.bridge
            .inspect_spec(spec)
            .await
            .map_err(|error| error.to_string())
    }

    async fn set_plugin_enabled(&self, entry_id: &str, enabled: bool) -> Result<Value, String> {
        let change = self
            .bridge
            .set_plugin_enabled(entry_id, enabled)
            .await
            .map_err(|error| error.to_string())?
            .report;
        Ok(json!({
            "changed": change.changed,
            "application": "applied",
            "stage": "enable",
            "target": entry_id,
            "enabled": enabled,
        }))
    }

    async fn bundle_detail(&self, name: &str, language: &str) -> Result<Value, String> {
        let profile = self.bridge.profile();
        let files = dsh_plugin_detail::local_files(&profile.dir, &profile.name);
        let languages =
            dsh_plugin_detail::language_chain(language).unwrap_or_else(|_| vec!["en".to_owned()]);
        let document = dsh_plugin_detail::read_package_document(
            &files,
            &format!("node_modules/{name}"),
            &languages,
            1_000_000,
            None,
        )
        .await
        .map_err(|error| error.message)?;
        Ok(match document {
            Some(document) => json!({
                "status": "found",
                "origin": match document.origin {
                    dsh_plugin_detail::PackageDocumentOrigin::Locale => "locale",
                    dsh_plugin_detail::PackageDocumentOrigin::Readme => "readme",
                },
                "path": document.path,
                "markdown": document.markdown,
            }),
            None => json!({"status": "none"}),
        })
    }

    async fn detail_image(
        &self,
        _name: &str,
        document: &str,
        path: &str,
    ) -> Result<Option<dsh_plugin_detail::DetailImage>, dsh_plugin_detail::DetailFailure> {
        let profile = self.bridge.profile();
        let Some(image) = dsh_plugin_detail::detail_image(document, path) else {
            return Ok(None);
        };
        let files = dsh_plugin_detail::local_files(&profile.dir, &profile.name);
        let bytes =
            dsh_plugin_detail::DetailFiles::read(&files, &image.path, 5 * 1024 * 1024, None)
                .await?;
        Ok(bytes.map(|bytes| dsh_plugin_detail::DetailImage {
            bytes,
            media_type: image.media_type,
        }))
    }

    async fn install(&self, spec: &str, request: &InstallRequest) -> Result<Value, String> {
        let mut params = InstallParams::new(spec);
        params.package_manager = Some(PackageManager::pnpm());
        params.save_exact = request.save_exact.then_some(true);
        params.registry = request.registry.clone();
        params.approved_builds.clone_from(&request.approved_builds);
        let outcome = match self.bridge.install_with(&params).await {
            Ok(outcome) => outcome,
            Err(dsh_plugin_bridge::BridgeError::Install {
                message,
                output,
                code,
                kind,
                details,
                ..
            }) if kind.as_deref() == Some("build-blocked")
                || !details.pending_builds.is_empty() =>
            {
                return Ok(json!({
                    "changed": false,
                    "application": "failed",
                    "stage": "install",
                    "target": spec,
                    "error": {
                        "code": code.unwrap_or_else(|| "operation-error".to_owned()),
                        "diagnostic": message,
                    },
                    "packageResult": {
                        "exitCode": details.exit_code.unwrap_or(1),
                        "output": output.unwrap_or_default(),
                        "truncated": details.truncated,
                        "logPath": "",
                        "kind": kind.unwrap_or_else(|| "build-blocked".to_owned()),
                    },
                    "pendingBuilds": details.pending_builds,
                }));
            }
            Err(error) => return Err(error.to_string()),
        };
        let report = outcome.report;
        if !request.enabled && report.bundle.as_deref() == Some(report.package_name.as_str()) {
            let _ = self
                .bridge
                .set_bundle_enabled(&report.package_name, false)
                .await;
        }
        Ok(json!({
            "changed": true,
            "application": "applied",
            "stage": "install",
            "target": report.package_name,
            "enabled": request.enabled,
            "bundle": report.bundle,
            "version": report.version,
            "approvedBuilds": report.approved_builds,
        }))
    }

    async fn remove(&self, name: &str) -> Result<(), String> {
        self.bridge
            .uninstall(name, &PackageManager::pnpm())
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn update(
        &self,
        name: &str,
        version: &str,
        spec: Option<&str>,
        registry: Option<&str>,
    ) -> Result<Value, String> {
        let installed = self.installed(name).await?.unwrap_or_default();
        let spec = spec.map_or_else(|| format!("{name}@{version}"), str::to_owned);
        let mut request = dsh_plugin_bridge::protocol::UpdateParams::new(name, spec);
        request.package_manager = Some(PackageManager::pnpm());
        request.registry = registry.map(str::to_owned);
        match self.bridge.update_with(&request).await {
            Ok(outcome) => Ok(json!({
                "from": installed,
                "to": version,
                "step": "install",
                "result": {
                    "changed": true,
                    "application": "applied",
                    "stage": "install",
                    "target": name,
                    "version": outcome.report.install.version,
                }
            })),
            Err(error) => Ok(json!({
                "from": installed,
                "to": version,
                "step": "install",
                "result": {
                    "changed": false,
                    "application": "failed",
                    "stage": "install",
                    "target": name,
                    "error": {"code": "operation-error", "diagnostic": error.to_string()},
                }
            })),
        }
    }
}

/// Turn the sidecar installed rows into the listing snapshot.
#[must_use]
pub fn profile_snapshot(installed: &[InstalledProfilePackage]) -> ProfileSnapshot {
    let mut snapshot = ProfileSnapshot::default();
    for entry in installed
        .iter()
        .filter(|entry| entry.plugin || entry.bundle)
    {
        if let Some(source) = &entry.source {
            snapshot
                .dependencies
                .insert(entry.name.clone(), source.clone());
        }
        if entry.bundle {
            snapshot.selected.push(entry.name.clone());
        }
        snapshot.installed.insert(
            entry.name.clone(),
            InstalledPackage {
                version: entry.version.clone(),
                description: None,
                bundle: entry.bundle,
            },
        );
    }
    snapshot
}

/// Open the credential store over the fixture home and serve it.
///
/// # Errors
///
/// Returns the store diagnostic when the provider cannot be opened.
pub fn credentials_at(home: &std::path::Path) -> Result<CredentialsApi, String> {
    let path = home.join(".credentials.yaml");
    let provider =
        LocalCredentialProvider::open(CredentialProviderConfig::for_path(&path).without_watch())
            .map_err(|error| format!("cannot open credentials: {error}"))?;
    let store: Arc<dyn CredentialStore> = Arc::new(Mutex::new(provider));
    Ok(CredentialsApi::with_store(store))
}

/// Locale languages the shipped packages carry.
const PLUGIN_LOCALES: [&str; 8] = ["de", "en", "es", "fr", "ja", "pt", "ru", "zh"];
/// Largest JSON display file admitted for one package.
const MAX_META_JSON_BYTES: usize = 256 * 1024;
/// Largest manifest icon admitted, as the oracle's bound.
const MAX_ICON_BYTES: usize = 256 * 1024;

async fn read_meta_json(
    files: &dyn dsh_plugin_detail::DetailFiles,
    path: &str,
) -> Option<serde_json::Value> {
    let bytes = files
        .read(path, MAX_META_JSON_BYTES, None)
        .await
        .ok()
        .flatten()?;
    serde_json::from_slice(&bytes).ok()
}

async fn read_meta_icon(
    files: &dyn dsh_plugin_detail::DetailFiles,
    package_dir: &str,
    path: &str,
) -> Option<String> {
    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return None;
    }
    let media_type = match path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())?
        .as_str()
    {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return None,
    };
    let bytes = files
        .read(&format!("{package_dir}/{path}"), MAX_ICON_BYTES, None)
        .await
        .ok()
        .flatten()?;
    use base64::Engine as _;
    Some(format!(
        "data:{media_type};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// Read an installed package's locale display metadata and manifest icon.
#[must_use]
pub async fn installed_plugin_meta(
    files: &dyn dsh_plugin_detail::DetailFiles,
    package_dir: &str,
) -> Option<BundleMeta> {
    let manifest = read_meta_json(files, &format!("{package_dir}/package.json")).await?;
    let fallback_title = manifest.get("name").and_then(serde_json::Value::as_str);
    let fallback_description = manifest
        .get("description")
        .and_then(serde_json::Value::as_str)
        .filter(|description| !description.is_empty());
    let mut meta = BundleMeta::default();
    for language in PLUGIN_LOCALES {
        let Some(locale) =
            read_meta_json(files, &format!("{package_dir}/locale/{language}.json")).await
        else {
            continue;
        };
        let Some(fields) = locale.get("meta") else {
            continue;
        };
        if let Some(title) = fields.get("title").and_then(serde_json::Value::as_str) {
            meta.title.insert(language.to_owned(), title.to_owned());
        }
        if let Some(description) = fields
            .get("description")
            .and_then(serde_json::Value::as_str)
        {
            meta.description
                .insert(language.to_owned(), description.to_owned());
        }
    }
    if !meta.title.contains_key("en")
        && let Some(title) = fallback_title
    {
        meta.title.insert("en".to_owned(), title.to_owned());
    }
    if !meta.description.contains_key("en")
        && let Some(description) = fallback_description
    {
        meta.description
            .insert("en".to_owned(), description.to_owned());
    }
    if let Some(icon) = manifest.get("icon").and_then(serde_json::Value::as_str) {
        meta.icon = read_meta_icon(files, package_dir, icon).await;
    }
    (!meta.title.is_empty() || !meta.description.is_empty() || meta.icon.is_some()).then_some(meta)
}

/// Compose the read-aloud Remote over the profile credential store, the
/// DeepSeek speech provider, and the host's live sessions.
///
/// # Errors
///
/// The credential document cannot be opened or the controller configuration is
/// invalid.
pub fn read_aloud_at(
    home: &std::path::Path,
    sessions: Arc<dyn dsh_web::SessionSource>,
) -> Result<dsh_web::ReadAloudApi, String> {
    let path = home.join(".credentials.yaml");
    let provider = dsh_credentials::LocalCredentialProvider::open(
        dsh_credentials::CredentialProviderConfig::for_path(&path).without_watch(),
    )
    .map_err(|error| format!("cannot open credentials: {error}"))?;
    let store: Arc<std::sync::Mutex<dsh_credentials::LocalCredentialProvider>> =
        Arc::new(std::sync::Mutex::new(provider));
    let source: Arc<dyn dsh_account::CredentialSource> = store;
    let auth = Arc::new(dsh_account::DeepSeekAuth::new(Some(source), None));
    let config = dsh_text_to_speech_deepseek::DeepSeekTtsConfig::default();
    let provider_id = config.provider_id.clone();
    let synthesis = dsh_text_to_speech_deepseek::DeepSeekSynthesis::new(auth, config)
        .map_err(|error| error.to_string())?;
    let speech = dsh_text_to_speech::TextToSpeech::new(dsh_text_to_speech::TextToSpeechConfig {
        default_provider: provider_id,
        voice: None,
    });
    speech
        .register(synthesis)
        .map_err(|error| format!("cannot register speech synthesis: {error}"))?;
    dsh_web::ReadAloudApi::with_source(speech, sessions, dsh_read_aloud::Config::default())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_absent_credential_resolves_to_none() {
        let directory = tempfile::tempdir().expect("temp");
        assert_eq!(
            resolve_credential(directory.path(), "DSH_TEST_MISSING_CREDENTIAL_XYZ"),
            None
        );
    }

    #[tokio::test]
    async fn mounts_the_market_with_the_settings_namespace() {
        let directory = tempfile::tempdir().expect("temp");
        let settings = settings_at(directory.path()).expect("settings");
        let api = market(settings).expect("market");
        assert!(api.mounted());
        let result = api
            .call("pluginMarket/listIndexes", &serde_json::Map::new())
            .await
            .expect("list");
        assert_eq!(result, json!([]));
    }

    #[tokio::test]
    async fn restores_configured_market_indexes_from_settings() {
        let directory = tempfile::tempdir().expect("temp");
        let settings = settings_at(directory.path()).expect("settings");
        settings
            .write(
                PLUGIN_MARKET_NS,
                &dsh_web::SettingsWrite::Update(
                    json!({ "indexes": ["http://127.0.0.1:9/fixture/index.json"] }),
                ),
                None,
            )
            .expect("store the index");
        let api = market(settings).expect("market");
        let result = api
            .call("pluginMarket/listIndexes", &serde_json::Map::new())
            .await
            .expect("list");
        assert_eq!(result[0]["url"], "http://127.0.0.1:9/fixture/index.json");
    }

    #[test]
    fn seeds_a_settings_namespace_from_a_bridge_descriptor() {
        let directory = tempfile::tempdir().expect("temp");
        let descriptor = dsh_plugin_bridge::SettingsNamespace {
            ns: "include:fixture-basic".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {"greeting": {"type": "string", "default": "hello"}},
                "additionalProperties": false
            }),
            value: json!({"greeting": "hi"}),
            applies: "live".to_owned(),
            revision: 1,
        };
        let view = settings_with_bridge(directory.path(), &[descriptor], None).expect("settings");
        let described = view.describe();
        let namespace = described["namespaces"]
            .as_array()
            .expect("namespaces")
            .iter()
            .find(|namespace| namespace["ns"] == "fixture-basic")
            .expect("fixture namespace");
        assert_eq!(namespace["value"], json!({"greeting": "hi"}));
        assert_eq!(namespace["schema"]["type"], "object");
        assert_eq!(namespace["schema"]["dict"]["greeting"]["type"], "string");
        assert_eq!(
            namespace["schema"]["dict"]["greeting"]["meta"]["default"],
            "hello"
        );
    }
    #[test]
    fn builds_the_listing_snapshot_from_installed_rows() {
        let snapshot = profile_snapshot(&[
            dsh_plugin_bridge::InstalledProfilePackage {
                name: "extra".to_owned(),
                version: Some("1.2.0".to_owned()),
                source: Some("^1.0.0".to_owned()),
                bundle: true,
                plugin: true,
            },
            dsh_plugin_bridge::InstalledProfilePackage {
                name: "shipped".to_owned(),
                version: Some("3.0.0".to_owned()),
                source: None,
                bundle: false,
                plugin: true,
            },
        ]);
        assert_eq!(snapshot.selected, vec!["extra"]);
        assert_eq!(snapshot.dependencies["extra"], "^1.0.0");
        assert_eq!(
            snapshot.installed["extra"].version.as_deref(),
            Some("1.2.0")
        );
        assert!(snapshot.installed["shipped"].version.is_some());
    }

    #[test]
    fn seeds_market_annotations_from_installed_profile_rows() {
        let mut exemptions = Exemptions::new();
        exemptions.insert(
            "fixture-bundle@1.0.0".to_owned(),
            vec!["0.0.0-test".to_owned()],
        );
        let profile = BridgeProfile::from_installed(&[
            dsh_plugin_bridge::InstalledProfilePackage {
                name: "fixture-bundle".to_owned(),
                version: Some("1.0.0".to_owned()),
                source: Some(
                    "git+https://example.test/repo.git#0123456789abcdef0123456789abcdef01234567"
                        .to_owned(),
                ),
                bundle: true,
                plugin: true,
            },
            dsh_plugin_bridge::InstalledProfilePackage {
                name: "extra".to_owned(),
                version: Some("2.0.0".to_owned()),
                source: Some("^2.0.0".to_owned()),
                bundle: false,
                plugin: true,
            },
        ], exemptions, "0.3.0-rc.2");
        assert_eq!(
            profile.exemptions()["fixture-bundle@1.0.0"],
            vec!["0.0.0-test".to_owned()]
        );
        let bundles = profile.bundles();
        assert_eq!(bundles.len(), 2);
        assert_eq!(bundles[0].name, "fixture-bundle");
        assert!(bundles[0].installed);
        assert_eq!(bundles[0].availability.as_deref(), Some("installation"));
        assert_eq!(bundles[0].update.as_deref(), Some("git"));
        assert_eq!(bundles[0].version.as_deref(), Some("1.0.0"));
        assert_eq!(bundles[1].availability.as_deref(), Some("profile"));
        assert_eq!(bundles[1].update.as_deref(), Some("registry"));
        assert_eq!(profile.runtime_version(), "0.3.0-rc.2");
    }
    #[tokio::test]
    async fn reads_installed_locale_metadata_and_icon() {
        let dir = tempfile::tempdir().expect("tempdir");
        let package = dir.path().join("node_modules/demo");
        std::fs::create_dir_all(package.join("locale")).expect("locale dir");
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"demo","description":"Fallback text","icon":"icon.svg"}"#,
        )
        .expect("manifest");
        std::fs::write(
            package.join("locale/en.json"),
            r#"{"meta":{"title":"Demo","description":"English detail"}}"#,
        )
        .expect("en");
        std::fs::write(
            package.join("locale/zh.json"),
            r#"{"meta":{"title":"演示","description":"中文详情"}}"#,
        )
        .expect("zh");
        std::fs::write(package.join("icon.svg"), "<svg/>").expect("icon");
        let files = dsh_plugin_detail::local_files(dir.path(), "rev");
        let meta = installed_plugin_meta(&files, "node_modules/demo")
            .await
            .expect("metadata");
        assert_eq!(meta.title.get("en").map(String::as_str), Some("Demo"));
        assert_eq!(meta.title.get("zh").map(String::as_str), Some("演示"));
        assert_eq!(
            meta.description.get("en").map(String::as_str),
            Some("English detail")
        );
        assert!(
            meta.icon
                .as_deref()
                .is_some_and(|icon| icon.starts_with("data:image/svg+xml;base64,"))
        );
    }

    #[test]
    fn composes_read_aloud_over_the_profile_credentials() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sessions: Arc<dyn dsh_web::SessionSource> = Arc::new(dsh_web::MemorySessions::new());
        let api = read_aloud_at(dir.path(), sessions).expect("compose");
        assert!(api.mounted());
    }
}
