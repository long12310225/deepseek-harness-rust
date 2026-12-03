//! Annotating one index plugin with the profile's installation facts, each
//! version's install arguments and DSH compatibility, and the default version.
//!
//! Ports `listingOf`, `installationOf`, and `compatibilityOf` from
//! `packages/boot/plugin-market/src/index.ts`.

use dsh_plugin_bridge::{Exemptions, PreflightError, evaluate};
use dsh_plugin_manager::pinned_git_origin;
use dsh_plugin_market_index::{
    LocalizedText, MarketEngines, MarketInstallTarget, MarketPlugin, MarketPluginMetadata,
    MarketRepository, MarketSource, MarketVersion, market_install_target,
};
use indexmap::IndexMap;
use semver::Version;
use serde::Serialize;
use serde_json::json;

/// How one plugin relates to the profile's bundles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarketInstallationStatus {
    /// Not installed and not shipped with the installation.
    NotInstalled,
    /// Installed at the measured version.
    Installed,
    /// Installed at an older version.
    UpdateAvailable,
    /// Installed at an unknown, invalid, or newer version.
    DifferentVersion,
    /// Shipped with the installation but not installed as a profile bundle.
    Provided,
}

/// A plugin's installation status and the installed version when known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketInstallation {
    /// Status.
    pub status: MarketInstallationStatus,
    /// Installed version when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
}

/// Whether the running DSH version satisfies a version's `engines.dsh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MarketCompatibility {
    /// Every requirement is satisfied.
    Compatible {
        /// Always true.
        compatible: bool,
    },
    /// At least one requirement is unmet.
    Incompatible {
        /// Always false.
        compatible: bool,
        /// Running DSH version.
        #[serde(rename = "runtimeVersion")]
        runtime_version: String,
        /// The unmet requirements, keyed `engines.dsh`.
        requirements: IndexMap<String, String>,
        /// Whether the profile exempts this exact package and runtime.
        exempted: bool,
    },
}

impl MarketCompatibility {
    /// Whether the version may run.
    #[must_use]
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible { compatible: true })
    }
}

/// One listed version with its compatibility and install arguments.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketListingVersion {
    /// Exact SemVer version.
    pub version: String,
    /// Publish time in Unix seconds.
    pub publish_timestamp: i64,
    /// Install source.
    pub source: MarketSource,
    /// Runtime requirements.
    pub engines: MarketEngines,
    /// Arguments that install this version.
    pub install: MarketInstallTarget,
    /// Whether the running DSH accepts it.
    pub compatibility: MarketCompatibility,
    /// Whether `updateBundle` accepts it for the installed Git copy.
    pub update: bool,
}

/// One index plugin with the profile-specific facts a market list displays.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketListingEntry {
    /// npm package name.
    pub name: String,
    /// Localized display title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<LocalizedText>,
    /// Localized description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<LocalizedText>,
    /// Base64 data URL or absolute URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Author.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Absolute http(s) page about the plugin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Source repository and package directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<MarketRepository>,
    /// Market-defined values.
    pub metadata: MarketPluginMetadata,
    /// Annotated versions in descending SemVer precedence.
    pub versions: Vec<MarketListingVersion>,
    /// The version installed by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_version: Option<String>,
    /// Relationship to the profile's bundles.
    pub installation: MarketInstallation,
}

/// The profile facts an annotation reads, one bundle at a time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledBundle {
    /// Package name.
    pub name: String,
    /// Installed version, when the profile reports one.
    pub version: Option<String>,
    /// Whether the profile installs it.
    pub installed: bool,
    /// Bundle availability, such as `installation`.
    pub availability: Option<String>,
    /// How the copy updates, such as `git`.
    pub update: Option<String>,
    /// Recorded install source.
    pub source: Option<String>,
}

/// Annotate one plugin with the profile's current bundles and exemptions.
///
/// # Errors
///
/// A malformed compatibility requirement, as the oracle's `listingOf` throws.
pub fn listing_of(
    plugin: &MarketPlugin,
    bundles: &[InstalledBundle],
    exemptions: &Exemptions,
    runtime_version: &str,
) -> Result<MarketListingEntry, PreflightError> {
    let bundle = bundles.iter().find(|bundle| bundle.name == plugin.name);
    let origin = bundle
        .filter(|bundle| bundle.update.as_deref() == Some("git"))
        .and_then(|bundle| bundle.source.as_deref())
        .and_then(pinned_git_origin);
    let installed_version = bundle.and_then(|bundle| bundle.version.as_deref());
    let mut versions = Vec::with_capacity(plugin.versions.len());
    for version in &plugin.versions {
        let install = market_install_target(&plugin.name, version);
        let update = origin.is_some()
            && installed_version.is_some_and(|installed| is_newer(&version.version, installed))
            && pinned_git_origin(&install.spec).as_ref() == origin.as_ref();
        versions.push(MarketListingVersion {
            version: version.version.clone(),
            publish_timestamp: version.publish_timestamp,
            source: version.source.clone(),
            engines: version.engines.clone(),
            install,
            compatibility: compatibility_of(&plugin.name, version, exemptions, runtime_version)?,
            update,
        });
    }
    let compatible: Vec<&MarketListingVersion> = versions
        .iter()
        .filter(|version| version.compatibility.is_compatible())
        .collect();
    let stable = plugin.versions.iter().any(|version| {
        Version::parse(&version.version).is_ok_and(|version| version.pre.is_empty())
    });
    let default_version = compatible
        .iter()
        .find(|version| {
            !stable || Version::parse(&version.version).is_ok_and(|version| version.pre.is_empty())
        })
        .map(|version| version.version.clone());
    let measured = default_version
        .clone()
        .or_else(|| versions.first().map(|version| version.version.clone()))
        .unwrap_or_default();
    Ok(MarketListingEntry {
        name: plugin.name.clone(),
        title: plugin.title.clone(),
        description: plugin.description.clone(),
        icon: plugin.icon.clone(),
        author: plugin.author.clone(),
        homepage: plugin.homepage.clone(),
        repository: plugin.repository.clone(),
        metadata: plugin.metadata.clone(),
        versions,
        default_version,
        installation: installation_of(bundle, &measured),
    })
}

fn is_newer(candidate: &str, installed: &str) -> bool {
    match (Version::parse(candidate), Version::parse(installed)) {
        (Ok(candidate), Ok(installed)) => candidate > installed,
        _ => false,
    }
}

fn installation_of(bundle: Option<&InstalledBundle>, version: &str) -> MarketInstallation {
    let Some(bundle) = bundle else {
        return MarketInstallation {
            status: MarketInstallationStatus::NotInstalled,
            installed_version: None,
        };
    };
    if !bundle.installed && bundle.availability.as_deref() != Some("installation") {
        return MarketInstallation {
            status: MarketInstallationStatus::NotInstalled,
            installed_version: None,
        };
    }
    if !bundle.installed {
        return MarketInstallation {
            status: MarketInstallationStatus::Provided,
            installed_version: bundle.version.clone(),
        };
    }
    let Some(installed_version) = bundle.version.clone() else {
        return MarketInstallation {
            status: MarketInstallationStatus::DifferentVersion,
            installed_version: None,
        };
    };
    if installed_version == version {
        return MarketInstallation {
            status: MarketInstallationStatus::Installed,
            installed_version: Some(installed_version),
        };
    }
    let newer = Version::parse(&installed_version).is_ok() && is_newer(version, &installed_version);
    MarketInstallation {
        status: if newer {
            MarketInstallationStatus::UpdateAvailable
        } else {
            MarketInstallationStatus::DifferentVersion
        },
        installed_version: Some(installed_version),
    }
}

fn compatibility_of(
    name: &str,
    version: &MarketVersion,
    exemptions: &Exemptions,
    runtime_version: &str,
) -> Result<MarketCompatibility, PreflightError> {
    let manifest = match &version.engines.dsh {
        Some(range) => json!({
            "name": name,
            "version": version.version,
            "engines": {"dsh": range},
        }),
        None => json!({"name": name, "version": version.version}),
    };
    Ok(match evaluate(&manifest, exemptions, runtime_version)? {
        None => MarketCompatibility::Compatible { compatible: true },
        Some(issue) => MarketCompatibility::Incompatible {
            compatible: false,
            runtime_version: issue.runtime_version,
            requirements: issue.requirements,
            exempted: issue.exempted,
        },
    })
}
