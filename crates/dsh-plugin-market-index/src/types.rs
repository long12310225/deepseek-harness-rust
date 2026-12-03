//! Validated plugin market index records.
//!
//! Ports `packages/util/plugin-market-index/src/types.ts`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A market-declared category or label: an opaque id's display title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketDeclaration {
    /// Display title.
    pub title: LocalizedText,
}

/// A market-declared sort key: its display title and initial direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketSortKeyDeclaration {
    /// Display title.
    pub title: LocalizedText,
    /// Initial direction.
    pub order: SortOrder,
}

/// Sort direction of a declared sort key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    /// Ascending.
    Asc,
    /// Descending.
    Desc,
}

/// Market-defined declarations; absent groups are empty records.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketIndexMetadata {
    /// Category declarations by id.
    pub categories: BTreeMap<String, MarketDeclaration>,
    /// Label declarations by id.
    pub labels: BTreeMap<String, MarketDeclaration>,
    /// Sort-key declarations by id.
    pub sort_keys: BTreeMap<String, MarketSortKeyDeclaration>,
}

/// Market-defined values of one plugin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketPluginMetadata {
    /// Declared category id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Free-form strings, conventionally from package keywords.
    pub keywords: Vec<String>,
    /// Declared label ids.
    pub labels: Vec<String>,
    /// Unavailable values are omitted; zero remains a measured value.
    pub sort_keys: BTreeMap<String, f64>,
}

/// Where a plugin's source code is published; display only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketRepository {
    /// Absolute http(s) URL of the repository's web page.
    pub url: String,
    /// Relative POSIX directory of the package inside the repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

/// Where one exact version is installed from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MarketSource {
    /// An npm package version.
    Npm {
        /// http(s) registry URL; absent means the client's configured registry.
        #[serde(skip_serializing_if = "Option::is_none")]
        registry: Option<String>,
    },
    /// A pinned Git commit.
    Git {
        /// Canonical https repository URL.
        url: String,
        /// Lowercase 40-hex-digit commit SHA.
        commit: String,
        /// Relative POSIX package directory.
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

/// Runtime requirements of one version.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketEngines {
    /// SemVer range of DSH versions the runtime runs on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dsh: Option<String>,
}

/// One installable version of a plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketVersion {
    /// Exact SemVer version.
    pub version: String,
    /// Publish time in Unix seconds.
    pub publish_timestamp: i64,
    /// Where this version is installed from.
    pub source: MarketSource,
    /// Runtime requirements.
    pub engines: MarketEngines,
}

/// One installable bundle and its listed versions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketPlugin {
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
    /// Absolute http(s) URL of a page about the plugin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Source repository and package directory; display only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<MarketRepository>,
    /// Market-defined values.
    pub metadata: MarketPluginMetadata,
    /// Non-empty, in descending SemVer precedence.
    pub versions: Vec<MarketVersion>,
}

/// One validated format-1 index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketIndex {
    /// Format version.
    pub format: u8,
    /// Localized title.
    pub title: LocalizedText,
    /// Localized description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<LocalizedText>,
    /// Market declarations.
    pub metadata: MarketIndexMetadata,
    /// Plugins in the index's default order.
    pub plugins: Vec<MarketPlugin>,
}

/// Localized text: one string, or a map from language id to string with `en`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LocalizedText {
    /// A single string.
    Plain(String),
    /// Language id to string; validation requires `en`.
    Localized(BTreeMap<String, String>),
}

impl LocalizedText {
    /// Every language variant.
    #[must_use]
    pub fn variants(&self) -> Vec<&str> {
        match self {
            Self::Plain(text) => vec![text.as_str()],
            Self::Localized(text) => text.values().map(String::as_str).collect(),
        }
    }
}

/// The arguments that install one exact version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketInstallTarget {
    /// Install spec accepted by `pnpm add`.
    pub spec: String,
    /// Registry to ask first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

/// A Git remote and the file it provides to a market index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitMarketIndexSource {
    /// Canonical `git+https`/`git+ssh` index address, including options.
    pub url: String,
    /// Remote without index options.
    pub repository: String,
    /// Repository-relative index file.
    pub path: String,
    /// Branch or full commit SHA.
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
}
