//! Profile bundle inventory for the plugin manager's listing.
//!
//! Ports the installed/profile/installation/missing core of `listBundles` in
//! `packages/boot/plugin-manager/src/index.ts`. Meta/rows/overrides and the
//! installation-provided official catalog are separate host inputs; this unit
//! supplies the package, version, selection, removal, and update facts.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::update::{
    BundleAvailability, UpdateCandidate, UpdateEligibility, UpdateTarget, update_refusal,
};

/// One row a bundle contributes, when known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleRowInfo {
    /// Loader row id.
    pub row_id: String,
    /// Module name the row mounts.
    pub module_name: String,
    /// Entry id, when the row is mounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
}

/// Localized display metadata attached to an official catalog entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleMeta {
    /// Localized titles keyed by language tag.
    #[serde(default)]
    pub title: std::collections::BTreeMap<String, String>,
    /// Localized descriptions keyed by language tag.
    #[serde(default)]
    pub description: std::collections::BTreeMap<String, String>,
    /// Optional data-URI icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// The ordinary package-manager target an official catalog entry installs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleInstallTarget {
    /// `pnpm add` spec.
    pub spec: String,
    /// Version the spec installs.
    pub version: String,
}

/// One bundle as the plugin manager lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleInfo {
    /// Package name.
    pub name: String,
    /// Shipped optional bundle or official catalog entry.
    pub official: bool,
    /// `installation`, `profile`, or `missing`.
    pub availability: String,
    /// Installed or offered version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Package manifest description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Selected in the profile manifest.
    pub enabled: bool,
    /// Declared as a profile dependency.
    pub installed: bool,
    /// Saved install spec for a profile dependency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Ships with the installation and is never removable.
    pub optional: bool,
    /// Whether uninstalling the bundle is allowed.
    pub removable: bool,
    /// How an update replaces it, when eligible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// Why the bundle cannot be removed, when it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_reason: Option<String>,
    /// Loader rows the bundle contributes.
    #[serde(default)]
    pub rows: Vec<BundleRowInfo>,
    /// Entry overrides recorded for the bundle.
    #[serde(default)]
    pub overrides: Vec<String>,
    /// Static display metadata for an official catalog entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<BundleMeta>,
    /// Install target for an official on-demand catalog entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_target: Option<BundleInstallTarget>,
}

/// One readable installed package.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledPackage {
    /// Manifest version.
    pub version: Option<String>,
    /// Manifest description.
    pub description: Option<String>,
    /// Whether the package declares `dsh.bundle`.
    pub bundle: bool,
}

/// The profile facts one listing reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileSnapshot {
    /// Recorded dependency specs by name.
    pub dependencies: BTreeMap<String, String>,
    /// `dsh.profile.bundles` selection.
    pub selected: Vec<String>,
    /// Readable installed package manifests by name.
    pub installed: BTreeMap<String, InstalledPackage>,
}

/// The inputs that are not part of the profile manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListingContext {
    /// Packages the installation ships.
    pub installation: Vec<String>,
    /// Bundles the installation offers as optional.
    pub optional: Vec<String>,
    /// Official on-demand catalog names, installed or not.
    pub catalog: Vec<String>,
    /// Packages that carry plugin management and cannot be removed.
    pub protected: Vec<String>,
}

/// List the profile's bundles with selection, removal, and update facts.
#[must_use]
pub fn list_bundles(snapshot: &ProfileSnapshot, context: &ListingContext) -> Vec<BundleInfo> {
    let installation: BTreeSet<&str> = context.installation.iter().map(String::as_str).collect();
    let optional: BTreeSet<&str> = context.optional.iter().map(String::as_str).collect();
    let catalog: BTreeSet<&str> = context.catalog.iter().map(String::as_str).collect();
    let protected: BTreeSet<&str> = context.protected.iter().map(String::as_str).collect();
    let selected: BTreeSet<&str> = snapshot.selected.iter().map(String::as_str).collect();
    let mut names: BTreeSet<&str> = BTreeSet::new();
    names.extend(snapshot.dependencies.keys().map(String::as_str));
    names.extend(selected.iter().copied());
    names.extend(installation.iter().copied());
    names.extend(catalog.iter().copied());
    names.extend(snapshot.installed.keys().map(String::as_str));

    names
        .into_iter()
        .map(|name| {
            let installed = snapshot.dependencies.contains_key(name);
            let shipped = installation.contains(name);
            let enabled = selected.contains(name);
            let optional = optional.contains(name);
            let official = optional || catalog.contains(name);
            let read_only = protected.contains(name);
            let package = snapshot.installed.get(name);
            let availability = if shipped {
                "installation"
            } else if package.is_some() || installed {
                "profile"
            } else {
                "missing"
            };
            let version = package.and_then(|package| package.version.clone());
            let source = snapshot
                .dependencies
                .get(name)
                .map(|value| source_spec(name, value));
            let removable =
                !read_only && ((installed && !shipped) || (enabled && !installed && !shipped));
            let read_only_reason = read_only.then(|| "management-required".to_owned());
            let update = update_kind(UpdateCandidate {
                name,
                installed,
                availability: if availability == "profile" {
                    BundleAvailability::Profile
                } else {
                    BundleAvailability::Other
                },
                official,
                version: version.as_deref(),
                source: source.as_deref(),
                read_only_reason: read_only_reason.as_deref(),
            });
            BundleInfo {
                name: name.to_owned(),
                official,
                availability: availability.to_owned(),
                version,
                description: package.and_then(|package| package.description.clone()),
                enabled,
                installed,
                source,
                optional,
                removable,
                update,
                read_only_reason,
                rows: Vec::new(),
                overrides: Vec::new(),
                install_target: None,
                meta: catalog
                    .contains(name)
                    .then(|| crate::official::catalog_meta(name))
                    .flatten()
                    .cloned(),
            }
        })
        .collect()
}

fn source_spec(name: &str, value: &str) -> String {
    if value.starts_with("git+")
        || value.starts_with("github:")
        || value.starts_with("gitlab:")
        || value.starts_with("bitbucket:")
        || value.starts_with("http://")
        || value.starts_with("https://")
        || value.starts_with("file:")
        || value.starts_with("link:")
        || value.starts_with("workspace:")
        || value.starts_with("npm:")
        || value.starts_with(".")
        || value.starts_with("~")
        || value.starts_with("/")
        || value.contains('#')
    {
        value.to_owned()
    } else {
        format!("{name}@{value}")
    }
}

fn update_kind(candidate: UpdateCandidate<'_>) -> Option<String> {
    match update_refusal(Some(&candidate), candidate.name) {
        UpdateEligibility::Target(UpdateTarget::Registry { .. }) => Some("registry".to_owned()),
        UpdateEligibility::Target(UpdateTarget::Git { .. }) => Some("git".to_owned()),
        UpdateEligibility::Refused(_) => None,
    }
}

/// Attach the running installation's version as the install target of every
/// official catalog row that is not installed, matching the oracle's
/// `officialBundleInstallTarget` registry case.
#[must_use]
pub fn with_official_install_targets(
    mut bundles: Vec<BundleInfo>,
    runtime_version: &str,
) -> Vec<BundleInfo> {
    for bundle in &mut bundles {
        if bundle.official && bundle.availability == "missing" {
            bundle.install_target = Some(BundleInstallTarget {
                spec: format!("{}@{runtime_version}", bundle.name),
                version: runtime_version.to_owned(),
            });
        }
    }
    bundles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(version: &str, bundle: bool) -> InstalledPackage {
        InstalledPackage {
            version: Some(version.to_owned()),
            description: Some(format!("{version} description")),
            bundle,
        }
    }

    fn snapshot() -> ProfileSnapshot {
        ProfileSnapshot {
            dependencies: BTreeMap::from([
                ("extra".to_owned(), "^1.0.0".to_owned()),
                ("plain".to_owned(), "^2.0.0".to_owned()),
                (
                    "git-extra".to_owned(),
                    "git+https://github.com/o/r.git#0123456789abcdef0123456789abcdef01234567"
                        .to_owned(),
                ),
            ]),
            selected: vec!["extra".to_owned(), "git-extra".to_owned()],
            installed: BTreeMap::from([
                ("extra".to_owned(), package("1.2.0", true)),
                ("plain".to_owned(), package("2.0.0", false)),
                ("git-extra".to_owned(), package("0.1.0", true)),
                ("shipped".to_owned(), package("3.0.0", true)),
            ]),
        }
    }

    fn context() -> ListingContext {
        ListingContext {
            installation: vec!["shipped".to_owned()],
            optional: vec!["shipped".to_owned()],
            catalog: vec!["offered".to_owned()],
            protected: vec!["plain".to_owned()],
        }
    }

    #[test]
    fn lists_selection_versions_removal_and_update_facts() {
        let bundles = list_bundles(&snapshot(), &context());
        let by_name = |name: &str| {
            bundles
                .iter()
                .find(|bundle| bundle.name == name)
                .expect(name)
        };

        let extra = by_name("extra");
        assert_eq!(extra.availability, "profile");
        assert_eq!(extra.version.as_deref(), Some("1.2.0"));
        assert_eq!(extra.description.as_deref(), Some("1.2.0 description"));
        assert!(extra.enabled && extra.installed && extra.removable);
        assert_eq!(extra.update.as_deref(), Some("registry"));
        assert_eq!(extra.source.as_deref(), Some("extra@^1.0.0"));

        let plain = by_name("plain");
        assert!(plain.installed);
        assert!(!plain.enabled);
        assert!(!plain.removable);
        assert_eq!(
            plain.read_only_reason.as_deref(),
            Some("management-required")
        );
        assert!(plain.update.is_none());

        let git = by_name("git-extra");
        assert_eq!(git.update.as_deref(), Some("git"));

        let shipped = by_name("shipped");
        assert_eq!(shipped.availability, "installation");
        assert!(shipped.official && shipped.optional);
        assert!(!shipped.installed && !shipped.enabled && !shipped.removable);
        assert!(shipped.update.is_none());

        let offered = by_name("offered");
        assert_eq!(offered.availability, "missing");
        assert!(offered.official && !offered.installed);
        assert!(!offered.removable);
    }

    #[test]
    fn an_unpinned_git_dependency_is_not_updatable() {
        let mut snapshot = snapshot();
        snapshot
            .dependencies
            .insert("git-extra".to_owned(), "github:o/r".to_owned());
        let bundles = list_bundles(&snapshot, &context());
        assert_eq!(
            bundles
                .iter()
                .find(|bundle| bundle.name == "git-extra")
                .expect("git-extra")
                .update,
            None
        );
    }

    #[test]
    fn official_catalog_rows_receive_a_registry_install_target() {
        let context = ListingContext {
            catalog: vec!["@deepseek-ai/dsh-subagent-claude-code".to_owned()],
            ..ListingContext::default()
        };
        let rows = with_official_install_targets(
            list_bundles(&ProfileSnapshot::default(), &context),
            "0.2.3-alpha.3",
        );
        let row = rows
            .iter()
            .find(|row| row.name == "@deepseek-ai/dsh-subagent-claude-code")
            .expect("catalog row");
        assert_eq!(row.availability, "missing");
        assert_eq!(
            row.install_target
                .as_ref()
                .map(|target| target.spec.as_str()),
            Some("@deepseek-ai/dsh-subagent-claude-code@0.2.3-alpha.3")
        );
    }
}
