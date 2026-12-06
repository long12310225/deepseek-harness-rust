//! Boot diagnostics for the desktop/web product.
//!
//! The plan's Phase 0 needs one report that answers: which profile the desktop
//! would boot, whether the sidecar bridge is configured, how many client-module
//! rows the served `dist` carries, which Remote namespaces the host exports,
//! and whether the client-required namespaces (including the Choose Workspace
//! `directoryPicker/pick` call) are present.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Remote namespaces the web product's client modules call.
///
/// A missing entry is the class of failure that surfaces as a dead button or a
/// rejected RPC (`gateway/invocation-unavailable`), so the report names them
/// explicitly.
pub const CLIENT_REQUIRED_NAMESPACES: &[&str] = &[
    "credentials",
    "directoryPicker",
    "pluginManager",
    "pluginMarket",
    "readAloud",
    "session",
    "settings",
    "workspace",
    "workspaceFiles",
];

/// The endpoint the client's Choose Workspace flow calls.
pub const CHOOSE_WORKSPACE_ENDPOINT: &str = "directoryPicker/pick";

/// The per-user Harness home (`$DSH_HOME`, else `~/.dsh`).
#[must_use]
pub fn default_home() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DSH_HOME") {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".dsh"))
}

/// One profile directory's summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSummary {
    /// Profile directory name.
    pub name: String,
    /// Absolute profile directory.
    pub dir: PathBuf,
    /// Bundle names the profile's `package.json` selects.
    pub bundles: Vec<String>,
}

fn read_profile(dir: &Path) -> Option<ProfileSummary> {
    let document = std::fs::read(dir.join("package.json")).ok()?;
    let parsed: Value = serde_json::from_slice(&document).ok()?;
    let bundles = parsed
        .get("dsh")
        .and_then(|dsh| dsh.get("profile"))
        .and_then(|profile| profile.get("bundles"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(ProfileSummary {
        name: dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        dir: dir.to_path_buf(),
        bundles,
    })
}

/// Every profile directory under `$DSH_HOME/profiles`, name-sorted.
#[must_use]
pub fn profiles(home: &Path) -> Vec<ProfileSummary> {
    let root = home.join("profiles");
    let Ok(level) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut summaries: Vec<ProfileSummary> = level
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| read_profile(&entry.path()))
        .collect();
    summaries.sort_by(|left, right| left.name.cmp(&right.name));
    summaries
}

fn client_module_rows(dist: Option<&Path>) -> (String, Vec<String>) {
    let Some(dist) = dist else {
        return ("none".to_owned(), Vec::new());
    };
    let Ok(document) = std::fs::read(dist.join("client-modules.json")) else {
        return ("none".to_owned(), Vec::new());
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&document) else {
        return ("invalid".to_owned(), Vec::new());
    };
    let rows = parsed
        .get("rows")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    ("vendor".to_owned(), rows)
}

fn served_namespaces() -> BTreeSet<&'static str> {
    dsh_web::method_specs()
        .filter_map(|spec| {
            spec.endpoint
                .split_once('/')
                .map(|(namespace, _)| namespace)
        })
        .filter(|namespace| !namespace.starts_with('$'))
        .collect()
}

fn missing_namespaces(served: &BTreeSet<&'static str>) -> Vec<String> {
    CLIENT_REQUIRED_NAMESPACES
        .iter()
        .filter(|namespace| !served.contains(**namespace))
        .map(|namespace| (*namespace).to_owned())
        .collect()
}

/// Build one diagnostics report.
#[must_use]
pub fn status(home: &Path, dist: Option<&Path>) -> Value {
    let profiles = profiles(home);
    let selected = profiles
        .iter()
        .find(|profile| profile.name == "web")
        .or_else(|| profiles.first());
    let (source, rows) = client_module_rows(dist);
    let served = served_namespaces();
    let missing = missing_namespaces(&served);
    let entry = std::env::var_os("DSH_SIDECAR_ENTRY").map(PathBuf::from);
    let profile_dir = std::env::var_os("DSH_PROFILE_DIR").map(PathBuf::from);
    let node = std::env::var_os("DSH_SIDECAR_NODE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("node"));
    let bridge_configured = entry.is_some() && profile_dir.is_some();
    let choose_workspace_available = served.contains("directoryPicker");
    json!({
        "harnessHome": home.to_string_lossy(),
        "profiles": profiles.iter().map(|profile| json!({
            "name": profile.name,
            "dir": profile.dir.to_string_lossy(),
            "bundles": profile.bundles,
        })).collect::<Vec<_>>(),
        "selectedProfile": selected.map(|profile| profile.name.clone()),
        "selectedProfileDir": selected.map(|profile| profile.dir.to_string_lossy().into_owned()),
        "sidecar": {
            "entry": entry.map(|path| path.to_string_lossy().into_owned()),
            "profileDir": profile_dir.map(|path| path.to_string_lossy().into_owned()),
            "node": node.to_string_lossy(),
            "configured": bridge_configured,
            "defaultStart": bridge_configured,
        },
        "clientModules": {
            "source": source,
            "count": rows.len(),
            "ids": rows,
        },
        "namespaces": {
            "served": served.iter().copied().collect::<Vec<_>>(),
            "missing": missing,
        },
        "chooseWorkspace": {
            "endpoint": CHOOSE_WORKSPACE_ENDPOINT,
            "available": choose_workspace_available,
            "errorWhenUnavailable": {
                "code": "gateway/invocation-unavailable",
                "message": format!(
                    "typert gateway: {CHOOSE_WORKSPACE_ENDPOINT}: no active Remote method exports this endpoint"
                ),
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, contents).expect("write");
    }

    fn fixture() -> (tempfile::TempDir, tempfile::TempDir) {
        let home = tempfile::tempdir().expect("home");
        write(
            &home.path().join("profiles/headless/package.json"),
            r#"{"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base","@deepseek-ai/dsh-headless"]}}}"#,
        );
        let dist = tempfile::tempdir().expect("dist");
        write(
            &dist.path().join("client-modules.json"),
            r#"{"rows":[{"id":"a"},{"id":"b"}]}"#,
        );
        (home, dist)
    }

    #[test]
    fn reports_the_selected_profile_and_bridge_state() {
        let (home, dist) = fixture();
        let report = status(home.path(), Some(dist.path()));
        assert_eq!(report["selectedProfile"], "headless");
        assert_eq!(report["profiles"][0]["bundles"][0], "@deepseek-ai/dsh-base");
        assert_eq!(report["clientModules"]["source"], "vendor");
        assert_eq!(report["clientModules"]["count"], 2);
        assert_eq!(report["clientModules"]["ids"][1], "b");
        assert_eq!(report["sidecar"]["defaultStart"], false);
    }

    #[test]
    fn names_the_missing_client_namespaces_and_the_choose_workspace_call() {
        let (home, dist) = fixture();
        let report = status(home.path(), Some(dist.path()));
        let missing: Vec<&str> = report["namespaces"]["missing"]
            .as_array()
            .expect("missing")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!missing.contains(&"workspace"), "{missing:?}");
        assert!(!missing.contains(&"directoryPicker"), "{missing:?}");
        assert!(
            report["namespaces"]["served"]
                .as_array()
                .expect("served")
                .iter()
                .any(|value| value == "workspace")
        );
        assert_eq!(report["chooseWorkspace"]["available"], true);
        assert_eq!(
            report["chooseWorkspace"]["errorWhenUnavailable"]["code"],
            "gateway/invocation-unavailable"
        );
    }

    #[test]
    fn prefers_a_web_profile_when_one_exists() {
        let (home, dist) = fixture();
        write(
            &home
                .path()
                .join("profiles")
                .join("web")
                .join("package.json"),
            r#"{"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-web-app"]}}}"#,
        );
        let report = status(home.path(), Some(dist.path()));
        assert_eq!(report["selectedProfile"], "web");
        assert_eq!(
            report["selectedProfileDir"].as_str(),
            Some(
                home.path()
                    .join("profiles")
                    .join("web")
                    .to_string_lossy()
                    .as_ref()
            )
        );
    }

    #[test]
    fn an_empty_home_reports_no_profile_and_no_rows() {
        let home = tempfile::tempdir().expect("home");
        let report = status(home.path(), None);
        assert!(report["selectedProfile"].is_null());
        assert_eq!(report["clientModules"]["source"], "none");
        assert_eq!(report["clientModules"]["count"], 0);
    }
}
