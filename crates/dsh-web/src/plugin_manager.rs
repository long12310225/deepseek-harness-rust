//! The `pluginManager` Remote namespace this host serves.
//!
//! The profile host supplies bundle facts, version lookups, and update
//! execution through a [`BundleSource`]; this module owns the wire descriptors
//! and the oracle's version list/failed-update envelopes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use semver::Version;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `pluginManager` namespace methods this host implements.
pub const PLUGIN_MANAGER_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "pluginManager/listBundles",
        parameters: &["options"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/listVersions",
        parameters: &["name", "options"],
        required: &["name"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/updateBundle",
        parameters: &["name", "version", "options"],
        required: &["name", "version"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/setBundleEnabled",
        parameters: &["name", "enabled"],
        required: &["name", "enabled"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/removeBundle",
        parameters: &["name"],
        required: &["name"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/listPlugins",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/registries",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/installBundle",
        parameters: &["spec", "options"],
        required: &["spec"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/readBundleDetail",
        parameters: &["name", "language", "options"],
        required: &["name"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/setPluginEnabled",
        parameters: &["entryId", "enabled"],
        required: &["entryId", "enabled"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/inspect",
        parameters: &["spec", "options"],
        required: &["spec"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/waitForInstall",
        parameters: &["requestId"],
        required: &["requestId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/cancelInstall",
        parameters: &["requestId"],
        required: &["requestId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/listVersionExemptions",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginManager/setVersionExemption",
        parameters: &["packageVersion", "runtimeVersion", "enabled", "acceptRisk"],
        required: &["packageVersion", "runtimeVersion", "enabled"],
        stream: false,
    },
];

/// Published versions and the registry metadata attached to each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionListing {
    /// Published version strings.
    pub versions: Vec<String>,
    /// Publication time by version.
    pub published_at: BTreeMap<String, String>,
    /// Registry dist-tags in registry order.
    pub dist_tags: Vec<(String, String)>,
}

/// One version's bundle, deprecation, and compatibility facts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionFacts {
    /// Whether the version declares a `dsh.bundle`.
    pub bundle: bool,
    /// The registry's deprecation message.
    pub deprecated: Option<String>,
    /// The oracle's incompatible-plugin projection, when the version refuses
    /// the running harness and no exact exemption applies.
    pub incompatible: Option<Value>,
}

/// Route serving images beside an installed bundle's detail document.
pub const PLUGIN_MANAGER_DETAIL_FILE_PATH: &str = "/api/plugin-manager/detail-file";

/// Maximum newer versions a listing returns, as the oracle's default.
pub const VERSION_LIST_LIMIT: usize = 20;

/// One bundle installation request.
#[derive(Clone, Debug, Default)]
pub struct InstallRequest {
    /// Activate the installed bundle (defaults to true).
    pub enabled: bool,
    /// Save the resolved registry version without a range.
    pub save_exact: bool,
    /// Registry asked first.
    pub registry: Option<String>,
    /// Pending build scripts the caller explicitly allowed.
    pub approved_builds: Vec<String>,
}

/// One host's plugin-manager backend.
#[async_trait]
pub trait BundleSource: Send + Sync {
    /// The `BundleInfo[]` value `listBundles` returns.
    ///
    /// # Errors
    ///
    /// The profile or installation facts could not be read.
    async fn list(&self) -> Result<Value, String>;

    /// The installed manifest version of one bundle.
    ///
    /// # Errors
    ///
    /// The profile facts could not be read.
    async fn installed(&self, _name: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Published versions and their registry metadata for one installed package.
    ///
    /// # Errors
    ///
    /// The registry query failed or is not available.
    async fn versions(&self, _name: &str) -> Result<VersionListing, String> {
        Err("published versions are not available in this host".to_owned())
    }

    /// One exact version's bundle, deprecation, and compatibility facts.
    ///
    /// # Errors
    ///
    /// The registry query failed or is not available.
    async fn version_facts(&self, _name: &str, _version: &str) -> Result<VersionFacts, String> {
        Ok(VersionFacts {
            bundle: true,
            deprecated: None,
            incompatible: None,
        })
    }

    /// One image beside an installed bundle's detail document.
    ///
    /// # Errors
    ///
    /// The image cannot be read from the bundle.
    async fn detail_image(
        &self,
        _name: &str,
        _document: &str,
        _path: &str,
    ) -> Result<Option<dsh_plugin_detail::DetailImage>, dsh_plugin_detail::DetailFailure> {
        Ok(None)
    }

    /// Replace one installed bundle, returning a `PluginUpdateResult` value.
    ///
    /// # Errors
    ///
    /// The update could not be attempted.
    async fn update(
        &self,
        _name: &str,
        _version: &str,
        _spec: Option<&str>,
        _registry: Option<&str>,
    ) -> Result<Value, String> {
        Err("updates are not available in this host".to_owned())
    }

    /// Select or deselect one installed bundle, returning a `ChangeResult`.
    ///
    /// # Errors
    ///
    /// The selection write failed or is not available.
    async fn set_enabled(&self, _name: &str, _enabled: bool) -> Result<Value, String> {
        Err("bundle selection is not available in this host".to_owned())
    }

    /// Remove one installed bundle.
    ///
    /// # Errors
    ///
    /// The removal failed or is not available.
    async fn remove(&self, _name: &str) -> Result<(), String> {
        Err("bundle removal is not available in this host".to_owned())
    }

    /// The `PluginInfo[]` value `listPlugins` returns.
    ///
    /// # Errors
    ///
    /// The plugin inventory could not be read.
    async fn plugins(&self) -> Result<Value, String> {
        Err("plugin inventory is not available in this host".to_owned())
    }

    /// The registries a package operation asks.
    ///
    /// # Errors
    ///
    /// The registry configuration could not be read.
    async fn registries(&self) -> Result<Value, String> {
        Ok(json!({"registry": Value::Null, "fallbackRegistries": [], "resolved": Value::Null}))
    }

    /// Install one bundle spec, returning a `ChangeResult`.
    ///
    /// # Errors
    ///
    /// The installation failed or is not available.
    async fn install(&self, _spec: &str, _request: &InstallRequest) -> Result<Value, String> {
        Err("bundle installation is not available in this host".to_owned())
    }

    /// Read one bundle's detail document.
    ///
    /// # Errors
    ///
    /// The document could not be read or is not available.
    async fn bundle_detail(&self, _name: &str, _language: &str) -> Result<Value, String> {
        Err("bundle detail is not available in this host".to_owned())
    }

    /// Enable or disable one plugin row, returning a `ChangeResult`.
    ///
    /// # Errors
    ///
    /// The patch write failed or is not available.
    async fn set_plugin_enabled(&self, _entry_id: &str, _enabled: bool) -> Result<Value, String> {
        Err("plugin-row enablement is not available in this host".to_owned())
    }

    /// Inspect one install spec.
    ///
    /// # Errors
    ///
    /// The inspection failed or is not available.
    async fn inspect(&self, _spec: &str) -> Result<Value, String> {
        Err("spec inspection is not available in this host".to_owned())
    }

    /// The profile's exact-version exemptions and reader warnings.
    ///
    /// # Errors
    ///
    /// The compatibility file could not be read.
    async fn version_exemptions(&self) -> Result<Value, String> {
        Ok(json!({ "exemptions": {}, "warnings": [] }))
    }

    /// Grant or revoke one exact package/runtime exemption, returning a
    /// `ChangeResult`.
    ///
    /// # Errors
    ///
    /// The identity is non-canonical, the risk was not acknowledged, or the
    /// compatibility file cannot be rewritten.
    async fn set_version_exemption(
        &self,
        _package_version: &str,
        _runtime_version: &str,
        _enabled: bool,
        _accept_risk: bool,
    ) -> Result<Value, String> {
        Err("version exemptions are not available in this host".to_owned())
    }
}

/// The `pluginManager` namespace this host serves.
#[derive(Clone)]
pub struct PluginManagerApi {
    source: Option<Arc<dyn BundleSource>>,
    installs: Arc<Mutex<HashMap<String, Value>>>,
}

impl std::fmt::Debug for PluginManagerApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginManagerApi")
            .field("mounted", &self.source.is_some())
            .field("installs", &self.installs.lock().map_or(0, |map| map.len()))
            .finish()
    }
}

impl PluginManagerApi {
    /// The namespace of a host that composes no bundle source.
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            source: None,
            installs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Read one image beside an installed bundle's detail document.
    ///
    /// # Errors
    ///
    /// The image cannot be read from the bundle.
    pub async fn detail_image(
        &self,
        name: &str,
        document: &str,
        path: &str,
    ) -> Result<Option<dsh_plugin_detail::DetailImage>, dsh_plugin_detail::DetailFailure> {
        let Some(source) = &self.source else {
            return Ok(None);
        };
        source.detail_image(name, document, path).await
    }

    /// Serve the namespace over one backend.
    #[must_use]
    pub fn with_source(source: Arc<dyn BundleSource>) -> Self {
        Self {
            source: Some(source),
            installs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Whether this host mounts a backend.
    #[must_use]
    pub fn mounted(&self) -> bool {
        self.source.is_some()
    }

    /// Dispatch one `pluginManager` method.
    ///
    /// # Errors
    ///
    /// `gateway/invocation-unavailable` when not mounted, `gateway/internal`
    /// when the backend fails, and `gateway/*` argument failures.
    pub async fn call(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(source) = &self.source else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        match endpoint {
            "pluginManager/listBundles" => {
                let value = source
                    .list()
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
                let names = args
                    .get("options")
                    .and_then(|options| options.get("names"))
                    .and_then(Value::as_array);
                if let Some(names) = names {
                    let wanted: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
                    if let Some(bundles) = value.as_array() {
                        return Ok(Value::Array(
                            bundles
                                .iter()
                                .filter(|bundle| {
                                    bundle
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .is_some_and(|name| wanted.contains(&name))
                                })
                                .cloned()
                                .collect(),
                        ));
                    }
                }
                Ok(value)
            }
            "pluginManager/listVersions" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "name must be a string"))?;
                let installed = source
                    .installed(name)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
                let Some(installed) = installed.filter(|version| parse_version(version).is_some())
                else {
                    return Ok(json!({
                        "status": "refused",
                        "problem": "not-updatable",
                        "reason": format!("{name} is not an installed profile dependency resolved from a registry"),
                        "attempts": [],
                    }));
                };
                let listing = source
                    .versions(name)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
                let mut newer: Vec<String> = listing
                    .versions
                    .into_iter()
                    .filter(|version| is_newer(&installed, version))
                    .collect();
                newer.sort_by(|left, right| {
                    let left = parse_version(left);
                    let right = parse_version(right);
                    right.cmp(&left)
                });
                newer.dedup();
                let omitted = newer.len().saturating_sub(VERSION_LIST_LIMIT);
                newer.truncate(VERSION_LIST_LIMIT);
                let mut rows = Vec::with_capacity(newer.len());
                for version in newer {
                    let facts = source
                        .version_facts(name, &version)
                        .await
                        .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
                    let prerelease =
                        parse_version(&version).is_some_and(|version| !version.pre.is_empty());
                    let tags: Vec<&String> = listing
                        .dist_tags
                        .iter()
                        .filter(|(_, tagged)| *tagged == version)
                        .map(|(tag, _)| tag)
                        .collect();
                    let mut row = Map::new();
                    row.insert("version".to_owned(), json!(version));
                    if let Some(published) = listing.published_at.get(&version) {
                        row.insert("publishedAt".to_owned(), json!(published));
                    }
                    row.insert("tags".to_owned(), json!(tags));
                    row.insert("prerelease".to_owned(), json!(prerelease));
                    row.insert("bundle".to_owned(), json!(facts.bundle));
                    if let Some(deprecated) = facts.deprecated {
                        row.insert("deprecated".to_owned(), json!(deprecated));
                    }
                    if let Some(incompatible) = facts.incompatible {
                        row.insert("incompatible".to_owned(), incompatible);
                    }
                    rows.push(Value::Object(row));
                }
                let versions = rows;
                Ok(json!({
                    "status": "listed",
                    "installed": installed,
                    "registry": Value::Null,
                    "attempts": [],
                    "versions": versions,
                    "omitted": omitted,
                }))
            }
            "pluginManager/updateBundle" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "name must be a string"))?;
                let version = args
                    .get("version")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "version must be a string"))?;
                let options = args.get("options").and_then(Value::as_object);
                let spec = options
                    .and_then(|options| options.get("spec"))
                    .and_then(Value::as_str);
                let registry = options
                    .and_then(|options| options.get("registry"))
                    .and_then(Value::as_str);
                let installed = source
                    .installed(name)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
                let Some(installed) = installed else {
                    return Ok(failed_update(
                        "",
                        version,
                        name,
                        "invalid-spec",
                        &format!("{name} is not an installed profile dependency"),
                    ));
                };
                if !is_newer(&installed, version) {
                    return Ok(failed_update(
                        &installed,
                        version,
                        name,
                        "invalid-spec",
                        &format!("{version} is not a version newer than the installed {installed}"),
                    ));
                }
                source
                    .update(name, version, spec, registry)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))
            }
            "pluginManager/setBundleEnabled" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "name must be a string"))?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| argument_refusal(endpoint, "enabled must be a boolean"))?;
                source
                    .set_enabled(name, enabled)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))
            }
            "pluginManager/listPlugins" => source
                .plugins()
                .await
                .map_err(|error| RpcFailure::new("gateway/internal", error, json!({}))),
            "pluginManager/registries" => source
                .registries()
                .await
                .map_err(|error| RpcFailure::new("gateway/internal", error, json!({}))),
            "pluginManager/installBundle" => {
                let spec = args
                    .get("spec")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "spec must be a string"))?;
                let options = args.get("options").and_then(Value::as_object);
                let request = InstallRequest {
                    enabled: options
                        .and_then(|options| options.get("enabled"))
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    save_exact: options
                        .and_then(|options| options.get("saveExact"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    registry: options
                        .and_then(|options| options.get("registry"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    approved_builds: options
                        .and_then(|options| options.get("approvedBuilds"))
                        .and_then(Value::as_array)
                        .map(|rows| {
                            rows.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                let request_id = options
                    .and_then(|options| options.get("requestId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let value = match source.install(spec, &request).await {
                    Ok(value) => value,
                    Err(error) => json!({
                        "changed": false,
                        "application": "failed",
                        "stage": "install",
                        "target": spec,
                        "error": {"code": "operation-error", "diagnostic": error},
                    }),
                };
                if let Some(request_id) = request_id {
                    self.installs
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(request_id, value.clone());
                }
                Ok(value)
            }
            "pluginManager/inspect" => {
                let spec = args
                    .get("spec")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "spec must be a string"))?;
                source
                    .inspect(spec)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))
            }
            "pluginManager/setPluginEnabled" => {
                let entry_id = args
                    .get("entryId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "entryId must be a string"))?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| argument_refusal(endpoint, "enabled must be a boolean"))?;
                match source.set_plugin_enabled(entry_id, enabled).await {
                    Ok(value) => Ok(value),
                    Err(error) => Ok(json!({
                        "changed": false,
                        "application": "failed",
                        "stage": "enable",
                        "target": entry_id,
                        "error": {"code": "operation-error", "diagnostic": error},
                    })),
                }
            }
            "pluginManager/readBundleDetail" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "name must be a string"))?;
                let language = args.get("language").and_then(Value::as_str).unwrap_or("en");
                source
                    .bundle_detail(name, language)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))
            }
            "pluginManager/waitForInstall" => {
                let request_id = args
                    .get("requestId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "requestId must be a string"))?;
                Ok(self
                    .installs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(request_id)
                    .cloned()
                    .unwrap_or(Value::Null))
            }
            "pluginManager/cancelInstall" => Ok(json!({"status": "not-running"})),
            "pluginManager/removeBundle" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "name must be a string"))?;
                match source.remove(name).await {
                    Ok(()) => Ok(json!({
                        "changed": true,
                        "application": "applied",
                        "stage": "remove",
                        "target": name,
                        "enabled": false,
                    })),
                    Err(error) => Ok(json!({
                        "changed": false,
                        "application": "failed",
                        "stage": "remove",
                        "target": name,
                        "error": {"code": "operation-error", "diagnostic": error},
                    })),
                }
            }
            "pluginManager/listVersionExemptions" => source
                .version_exemptions()
                .await
                .map_err(|error| RpcFailure::new("gateway/internal", error, json!({}))),
            "pluginManager/setVersionExemption" => {
                let package_version = args
                    .get("packageVersion")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "packageVersion must be a string"))?;
                let runtime_version = args
                    .get("runtimeVersion")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "runtimeVersion must be a string"))?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| argument_refusal(endpoint, "enabled must be a boolean"))?;
                let accept_risk = args
                    .get("acceptRisk")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                source
                    .set_version_exemption(package_version, runtime_version, enabled, accept_risk)
                    .await
                    .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))
            }
            _ => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )),
        }
    }
}

fn argument_refusal(endpoint: &str, message: &str) -> RpcFailure {
    RpcFailure::new(
        "gateway/arguments-invalid",
        format!("{endpoint}: {message}"),
        json!({}),
    )
}

fn parse_version(value: &str) -> Option<Version> {
    let value = value.trim();
    let value = value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .unwrap_or(value);
    Version::parse(value).ok()
}

fn is_newer(installed: &str, candidate: &str) -> bool {
    match (parse_version(installed), parse_version(candidate)) {
        (Some(installed), Some(candidate)) => candidate > installed,
        _ => false,
    }
}

fn failed_update(from: &str, to: &str, target: &str, code: &str, diagnostic: &str) -> Value {
    json!({
        "from": from,
        "to": to,
        "step": "check",
        "result": {
            "changed": false,
            "application": "failed",
            "stage": "install",
            "target": target,
            "error": {"code": code, "diagnostic": diagnostic},
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;

    #[async_trait]
    impl BundleSource for Fixed {
        async fn list(&self) -> Result<Value, String> {
            Ok(json!([{"name": "extra", "availability": "profile", "enabled": true}]))
        }

        async fn installed(&self, name: &str) -> Result<Option<String>, String> {
            Ok((name == "extra").then(|| "1.0.0".to_owned()))
        }

        async fn version_exemptions(&self) -> Result<Value, String> {
            Ok(json!({
                "exemptions": {"extra@1.0.0": ["0.3.0-rc.2"]},
                "warnings": [],
            }))
        }

        async fn set_version_exemption(
            &self,
            package_version: &str,
            runtime_version: &str,
            enabled: bool,
            _accept_risk: bool,
        ) -> Result<Value, String> {
            Ok(json!({
                "changed": true,
                "application": "applied",
                "stage": "enable",
                "target": package_version,
                "enabled": enabled,
                "runtimeVersion": runtime_version,
            }))
        }

        async fn versions(&self, _name: &str) -> Result<VersionListing, String> {
            Ok(VersionListing {
                versions: vec![
                    "1.0.0".to_owned(),
                    "1.2.0".to_owned(),
                    "2.0.0".to_owned(),
                    "2.1.0-beta.1".to_owned(),
                ],
                published_at: BTreeMap::from([(
                    "2.0.0".to_owned(),
                    "2024-03-01T00:00:00.000Z".to_owned(),
                )]),
                dist_tags: vec![
                    ("latest".to_owned(), "2.0.0".to_owned()),
                    ("beta".to_owned(), "2.1.0-beta.1".to_owned()),
                ],
            })
        }

        async fn detail_image(
            &self,
            _name: &str,
            document: &str,
            path: &str,
        ) -> Result<Option<dsh_plugin_detail::DetailImage>, dsh_plugin_detail::DetailFailure>
        {
            Ok((document == "README.md" && path == "img/a.png").then(|| {
                dsh_plugin_detail::DetailImage {
                    bytes: vec![0x89, b'P', b'N', b'G'],
                    media_type: "image/png".to_owned(),
                }
            }))
        }

        async fn version_facts(&self, _name: &str, version: &str) -> Result<VersionFacts, String> {
            Ok(match version {
                "2.1.0-beta.1" => VersionFacts {
                    bundle: true,
                    deprecated: Some("use 2.0.0".to_owned()),
                    incompatible: None,
                },
                "1.2.0" => VersionFacts {
                    bundle: false,
                    deprecated: None,
                    incompatible: Some(json!({
                        "name": "extra",
                        "version": "1.2.0",
                        "runtimeVersion": "0.3.0-rc.2",
                        "requirements": {"engines.dsh": "^0.3.0"},
                    })),
                },
                _ => VersionFacts {
                    bundle: true,
                    deprecated: None,
                    incompatible: None,
                },
            })
        }

        async fn update(
            &self,
            name: &str,
            version: &str,
            _spec: Option<&str>,
            _registry: Option<&str>,
        ) -> Result<Value, String> {
            Ok(json!({
                "from": "1.0.0",
                "to": version,
                "step": "install",
                "result": {"changed": true, "application": "applied", "stage": "install", "target": name}
            }))
        }

        async fn set_enabled(&self, name: &str, enabled: bool) -> Result<Value, String> {
            Ok(
                json!({"changed": true, "application": "applied", "stage": "enable", "target": name, "enabled": enabled}),
            )
        }

        async fn remove(&self, _name: &str) -> Result<(), String> {
            Ok(())
        }

        async fn plugins(&self) -> Result<Value, String> {
            Ok(
                json!([{"entryId": "row-1", "moduleName": "./index.js", "enabled": true, "fiberPhase": "active", "patchId": "row-1"}]),
            )
        }

        async fn install(&self, spec: &str, request: &InstallRequest) -> Result<Value, String> {
            Ok(json!({
                "changed": true,
                "application": "applied",
                "stage": "install",
                "target": spec,
                "enabled": request.enabled,
                "bundle": spec,
            }))
        }

        async fn bundle_detail(&self, name: &str, _language: &str) -> Result<Value, String> {
            Ok(
                json!({"status": "found", "path": "README.md", "mediaType": "text/markdown", "document": name}),
            )
        }

        async fn set_plugin_enabled(&self, entry_id: &str, enabled: bool) -> Result<Value, String> {
            Ok(
                json!({"changed": true, "application": "applied", "stage": "enable", "target": entry_id, "enabled": enabled}),
            )
        }

        async fn inspect(&self, spec: &str) -> Result<Value, String> {
            Ok(
                json!({"status": "accepted", "kind": "registry", "name": spec, "bundle": Value::Null, "registry": Value::Null}),
            )
        }
    }

    fn api() -> PluginManagerApi {
        PluginManagerApi::with_source(Arc::new(Fixed))
    }

    #[tokio::test]
    async fn lists_newer_versions_newest_first() {
        let mut args = Map::new();
        args.insert("name".to_owned(), json!("extra"));
        args.insert("options".to_owned(), json!({}));
        let value = api()
            .call("pluginManager/listVersions", &args)
            .await
            .expect("list");
        assert_eq!(value["status"], "listed");
        assert_eq!(value["installed"], "1.0.0");
        assert_eq!(value["registry"], Value::Null);
        let versions = value["versions"].as_array().expect("versions");
        assert_eq!(
            versions
                .iter()
                .map(|version| version["version"].as_str().expect("version"))
                .collect::<Vec<_>>(),
            vec!["2.1.0-beta.1", "2.0.0", "1.2.0"]
        );
        assert_eq!(versions[0]["prerelease"], true);
        assert_eq!(versions[0]["tags"], json!(["beta"]));
        assert_eq!(versions[1]["publishedAt"], "2024-03-01T00:00:00.000Z");
        assert_eq!(versions[1]["tags"], json!(["latest"]));
        assert_eq!(versions[0]["deprecated"], "use 2.0.0");
        assert_eq!(versions[2]["bundle"], false);
        assert_eq!(
            versions[2]["incompatible"]["requirements"]["engines.dsh"],
            "^0.3.0"
        );
        assert_eq!(value["omitted"], 0);
    }

    #[tokio::test]
    async fn updates_and_refuses_an_older_version() {
        let mut args = Map::new();
        args.insert("name".to_owned(), json!("extra"));
        args.insert("version".to_owned(), json!("2.0.0"));
        let value = api()
            .call("pluginManager/updateBundle", &args)
            .await
            .expect("update");
        assert_eq!(value["result"]["changed"], true);

        args.insert("version".to_owned(), json!("0.9.0"));
        let value = api()
            .call("pluginManager/updateBundle", &args)
            .await
            .expect("refused");
        assert_eq!(value["result"]["changed"], false);
        assert_eq!(value["result"]["error"]["code"], "invalid-spec");
    }

    #[tokio::test]
    async fn inspects_a_spec_through_the_source() {
        let mut args = Map::new();
        args.insert("spec".to_owned(), json!("extra"));
        let value = api()
            .call("pluginManager/inspect", &args)
            .await
            .expect("inspect");
        assert_eq!(value["status"], "accepted");
        assert_eq!(value["kind"], "registry");
        assert_eq!(value["name"], "extra");
    }

    #[tokio::test]
    async fn toggles_a_plugin_row_through_the_source() {
        let mut args = Map::new();
        args.insert("entryId".to_owned(), json!("row-1"));
        args.insert("enabled".to_owned(), json!(false));
        let value = api()
            .call("pluginManager/setPluginEnabled", &args)
            .await
            .expect("toggle");
        assert_eq!(value["changed"], true);
        assert_eq!(value["target"], "row-1");
        assert_eq!(value["enabled"], false);
    }

    #[tokio::test]
    async fn reads_a_bundle_detail_through_the_source() {
        let mut args = Map::new();
        args.insert("name".to_owned(), json!("extra"));
        let value = api()
            .call("pluginManager/readBundleDetail", &args)
            .await
            .expect("detail");
        assert_eq!(value["status"], "found");
        assert_eq!(value["document"], "extra");
    }

    #[tokio::test]
    async fn remembers_an_install_for_wait_and_cancel() {
        let api = api();
        let mut args = Map::new();
        args.insert("spec".to_owned(), json!("extra@2.0.0"));
        args.insert("options".to_owned(), json!({"requestId": "req-1"}));
        api.call("pluginManager/installBundle", &args)
            .await
            .expect("install");
        let mut wait = Map::new();
        wait.insert("requestId".to_owned(), json!("req-1"));
        let result = api
            .call("pluginManager/waitForInstall", &wait)
            .await
            .expect("wait");
        assert_eq!(result["changed"], true);
        wait.insert("requestId".to_owned(), json!("missing"));
        assert_eq!(
            api.call("pluginManager/waitForInstall", &wait)
                .await
                .expect("wait"),
            Value::Null
        );
        let mut cancel = Map::new();
        cancel.insert("requestId".to_owned(), json!("req-1"));
        assert_eq!(
            api.call("pluginManager/cancelInstall", &cancel)
                .await
                .expect("cancel")["status"],
            "not-running"
        );
    }

    #[tokio::test]
    async fn installs_a_bundle_through_the_source() {
        let mut args = Map::new();
        args.insert("spec".to_owned(), json!("extra@2.0.0"));
        args.insert(
            "options".to_owned(),
            json!({"enabled": true, "saveExact": true}),
        );
        let value = api()
            .call("pluginManager/installBundle", &args)
            .await
            .expect("install");
        assert_eq!(value["changed"], true);
        assert_eq!(value["stage"], "install");
        assert_eq!(value["target"], "extra@2.0.0");
        assert_eq!(value["enabled"], true);
    }

    #[tokio::test]
    async fn reports_the_registry_configuration() {
        let value = api()
            .call("pluginManager/registries", &Map::new())
            .await
            .expect("registries");
        assert_eq!(value["registry"], Value::Null);
        assert_eq!(value["fallbackRegistries"], json!([]));
        assert_eq!(value["resolved"], Value::Null);
    }

    #[tokio::test]
    async fn lists_plugin_rows_through_the_source() {
        let value = api()
            .call("pluginManager/listPlugins", &Map::new())
            .await
            .expect("plugins");
        assert_eq!(value[0]["entryId"], "row-1");
        assert_eq!(value[0]["fiberPhase"], "active");
    }

    #[tokio::test]
    async fn removes_a_bundle_through_the_source() {
        let mut args = Map::new();
        args.insert("name".to_owned(), json!("extra"));
        let value = api()
            .call("pluginManager/removeBundle", &args)
            .await
            .expect("remove");
        assert_eq!(value["changed"], true);
        assert_eq!(value["stage"], "remove");
        assert_eq!(value["target"], "extra");
    }

    #[tokio::test]
    async fn toggles_a_bundle_through_the_source() {
        let mut args = Map::new();
        args.insert("name".to_owned(), json!("extra"));
        args.insert("enabled".to_owned(), json!(true));
        let value = api()
            .call("pluginManager/setBundleEnabled", &args)
            .await
            .expect("toggle");
        assert_eq!(value["changed"], true);
        assert_eq!(value["stage"], "enable");
        assert_eq!(value["target"], "extra");
    }

    #[tokio::test]
    async fn lists_bundles_from_the_source_and_refuses_when_unmounted() {
        let value = api()
            .call("pluginManager/listBundles", &Map::new())
            .await
            .expect("list");
        assert_eq!(value[0]["name"], "extra");
        let mut filtered = Map::new();
        filtered.insert("options".to_owned(), json!({"names": ["extra"]}));
        let selected = api()
            .call("pluginManager/listBundles", &filtered)
            .await
            .expect("filtered list");
        assert_eq!(selected.as_array().map(Vec::len), Some(1));
        let mut empty = Map::new();
        empty.insert("options".to_owned(), json!({"names": []}));
        assert_eq!(
            api()
                .call("pluginManager/listBundles", &empty)
                .await
                .expect("empty list"),
            json!([])
        );
        let error = PluginManagerApi::unavailable()
            .call("pluginManager/listBundles", &Map::new())
            .await
            .expect_err("unmounted");
        assert_eq!(error.to_wire()["code"], "gateway/invocation-unavailable");
    }

    struct Many;

    #[async_trait]
    impl BundleSource for Many {
        async fn list(&self) -> Result<Value, String> {
            Ok(json!([]))
        }

        async fn installed(&self, _name: &str) -> Result<Option<String>, String> {
            Ok(Some("1.0.0".to_owned()))
        }

        async fn versions(&self, _name: &str) -> Result<VersionListing, String> {
            Ok(VersionListing {
                versions: (1..=25).map(|minor| format!("2.{minor}.0")).collect(),
                ..VersionListing::default()
            })
        }
    }

    #[tokio::test]
    async fn reads_a_detail_image_through_the_source() {
        let image = api()
            .detail_image("extra", "README.md", "img/a.png")
            .await
            .expect("image")
            .expect("found");
        assert_eq!(image.media_type, "image/png");
        assert_eq!(image.bytes, vec![0x89, b'P', b'N', b'G']);
        assert!(
            api()
                .detail_image("extra", "README.md", "img/missing.png")
                .await
                .expect("none")
                .is_none()
        );
    }

    #[tokio::test]
    async fn caps_a_listing_at_twenty_and_reports_omitted() {
        let manager = PluginManagerApi::with_source(Arc::new(Many));
        let mut args = Map::new();
        args.insert("name".to_owned(), json!("extra"));
        let value = manager
            .call("pluginManager/listVersions", &args)
            .await
            .expect("list");
        let versions = value["versions"].as_array().expect("versions");
        assert_eq!(versions.len(), 20);
        assert_eq!(versions[0]["version"], "2.25.0");
        assert_eq!(versions[19]["version"], "2.6.0");
        assert_eq!(value["omitted"], 5);
    }
    #[tokio::test]
    async fn reads_and_sets_version_exemptions() {
        let value = api()
            .call("pluginManager/listVersionExemptions", &Map::new())
            .await
            .expect("list");
        assert_eq!(value["exemptions"]["extra@1.0.0"][0], "0.3.0-rc.2");
        assert_eq!(value["warnings"], json!([]));

        let mut args = Map::new();
        args.insert("packageVersion".to_owned(), json!("extra@1.0.0"));
        args.insert("runtimeVersion".to_owned(), json!("0.3.0-rc.2"));
        args.insert("enabled".to_owned(), json!(true));
        args.insert("acceptRisk".to_owned(), json!(true));
        let value = api()
            .call("pluginManager/setVersionExemption", &args)
            .await
            .expect("set");
        assert_eq!(value["changed"], true);
        assert_eq!(value["target"], "extra@1.0.0");
        assert_eq!(value["runtimeVersion"], "0.3.0-rc.2");

        let mut missing = Map::new();
        missing.insert("packageVersion".to_owned(), json!("extra@1.0.0"));
        let error = api()
            .call("pluginManager/setVersionExemption", &missing)
            .await
            .expect_err("missing arguments");
        assert_eq!(error.code, "gateway/arguments-invalid");
    }
}
