//! The agent-facing, read-only `plugin_market` tool.
//!
//! Ports `packages/boot/plugin-market/src/tools.ts` and `error.ts` over
//! [`PluginMarket`]: list configured indexes, list one index's bundles, or list
//! one bundle's versions. The Cordis registration and tool schema live in the
//! host; this module is the argument validation, market reads, and the JSON the
//! model sees.

use crate::listing::{MarketListingEntry, MarketListingVersion};
use crate::query::{MarketQuery, MarketSort};
use crate::service::{MarketError, PluginMarket};
use crate::source::normalize_index_url;
use dsh_plugin_market_index::LocalizedText;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::future::Future;
use tokio_util::sync::CancellationToken;

/// Every `plugin_market` tool failure code.
pub const PLUGIN_MARKET_ERROR_CODES: [&str; 6] = [
    "PLUGIN_MARKET_INDEX_NOT_FOUND",
    "PLUGIN_MARKET_INVALID_INDEX_URL",
    "PLUGIN_MARKET_FETCH_FAILED",
    "PLUGIN_MARKET_INVALID_INDEX",
    "PLUGIN_MARKET_PLUGIN_NOT_FOUND",
    "PLUGIN_MARKET_FAILED",
];

/// Longest market-supplied title, description, or author the model sees, in
/// UTF-16 code units.
pub const MAX_TEXT: usize = 300;

/// Default page size of the tool.
pub const DEFAULT_LIMIT: i64 = 25;

/// The tool's action.
#[expect(
    clippy::enum_variant_names,
    reason = "the wire actions are list_indexes, list_plugins, and list_versions"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketToolAction {
    /// List the configured index sources.
    ListIndexes,
    /// List the bundles of one index.
    ListPlugins,
    /// List one bundle's versions.
    ListVersions,
}

/// The tool's arguments.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct MarketToolArgs {
    /// Operation to run.
    pub action: MarketToolAction,
    /// Index URL for `list_plugins` and `list_versions`.
    #[serde(default)]
    pub target: Option<String>,
    /// Bundle name for `list_versions`.
    #[serde(default)]
    pub name: Option<String>,
    /// Fuzzy words for `list_plugins`.
    #[serde(default)]
    pub query: Option<String>,
    /// Zero-based offset for paging.
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size from 1 to 100.
    #[serde(default)]
    pub limit: Option<i64>,
}

/// A coded tool failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct MarketToolError {
    /// Stable code, such as `PLUGIN_MARKET_INDEX_NOT_FOUND`.
    pub code: &'static str,
    /// Model-facing message.
    pub message: String,
}

impl MarketToolError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn invalid_arguments(violation: &str) -> Self {
        Self::new("INVALID_ARGS", format!("invalid arguments: {violation}"))
    }

    fn cancelled() -> Self {
        Self::new("CANCELLED", "cancelled")
    }

    fn from_market(error: MarketError) -> Self {
        match error {
            MarketError::Remote(remote) => {
                let code = match remote.code() {
                    "plugin-market/unknown-index" => "PLUGIN_MARKET_INDEX_NOT_FOUND",
                    "plugin-market/invalid-index-url" => "PLUGIN_MARKET_INVALID_INDEX_URL",
                    "plugin-market/fetch-failed" => "PLUGIN_MARKET_FETCH_FAILED",
                    "plugin-market/invalid-index" => "PLUGIN_MARKET_INVALID_INDEX",
                    _ => "PLUGIN_MARKET_FAILED",
                };
                Self::new(code, remote.message())
            }
            MarketError::Preflight(error) => Self::new("PLUGIN_MARKET_FAILED", error.to_string()),
        }
    }
}

/// Run one tool call and return the JSON string the model sees.
///
/// # Errors
///
/// `INVALID_ARGS` for missing or out-of-range arguments, a mapped
/// `PLUGIN_MARKET_*` failure, or `CANCELLED`.
pub async fn execute(
    market: &PluginMarket,
    args: &MarketToolArgs,
    cancellation: Option<&CancellationToken>,
) -> Result<String, MarketToolError> {
    let value = match args.action {
        MarketToolAction::ListIndexes => list_indexes(market),
        MarketToolAction::ListPlugins => {
            let target = args.target.as_deref().ok_or_else(|| {
                MarketToolError::invalid_arguments("target index URL is required")
            })?;
            let (offset, limit) = page_of(args.offset, args.limit)?;
            let text = args.query.clone().unwrap_or_default();
            let sort = if text.trim().is_empty() {
                MarketSort::Index
            } else {
                MarketSort::Relevance
            };
            let query = MarketQuery {
                text: Some(text),
                category: None,
                labels: Vec::new(),
                sort,
                offset,
                limit,
            };
            let result = read(market.search(target, &query, false, None), cancellation).await?;
            list_plugins(&result)
        }
        MarketToolAction::ListVersions => {
            let target = args.target.as_deref().ok_or_else(|| {
                MarketToolError::invalid_arguments("target index URL is required")
            })?;
            let name = args
                .name
                .as_deref()
                .ok_or_else(|| MarketToolError::invalid_arguments("name is required"))?;
            let (offset, limit) = page_of(args.offset, args.limit)?;
            let entry = read(market.entry(target, name), cancellation).await?;
            let Some(entry) = entry else {
                return Err(MarketToolError::new(
                    "PLUGIN_MARKET_PLUGIN_NOT_FOUND",
                    format!("{name} is not listed in {target}"),
                ));
            };
            list_versions(&entry, offset, limit)
        }
    };
    serde_json::to_string(&value)
        .map_err(|error| MarketToolError::new("PLUGIN_MARKET_FAILED", error.to_string()))
}

async fn read<T>(
    future: impl Future<Output = Result<T, MarketError>>,
    cancellation: Option<&CancellationToken>,
) -> Result<T, MarketToolError> {
    match cancellation {
        Some(token) => tokio::select! {
            biased;
            () = token.cancelled() => Err(MarketToolError::cancelled()),
            result = future => result.map_err(MarketToolError::from_market),
        },
        None => future.await.map_err(MarketToolError::from_market),
    }
}

fn list_indexes(market: &PluginMarket) -> Value {
    let indexes: Vec<Value> = market
        .list_indexes()
        .into_iter()
        .filter(|source| can_list_index(&source.url))
        .map(|source| {
            let mut object = Map::new();
            object.insert("url".to_owned(), json!(source.url));
            object.insert(
                "title".to_owned(),
                english(source.title.as_ref()).map_or(Value::Null, Value::String),
            );
            if let Some(error) = source.error {
                object.insert("error".to_owned(), json!(error));
            }
            Value::Object(object)
        })
        .collect();
    json!({"indexes": indexes})
}

fn list_plugins(result: &crate::service::MarketSearchResult) -> Value {
    let mut root = Map::new();
    root.insert(
        "index".to_owned(),
        english(Some(&result.title)).map_or(Value::Null, Value::String),
    );
    root.insert(
        "entries".to_owned(),
        Value::Array(result.entries.iter().map(entry_value).collect()),
    );
    root.insert("total".to_owned(), json!(result.total));
    root.insert(
        "nextOffset".to_owned(),
        result
            .next_offset
            .map_or(Value::Null, |offset| json!(offset)),
    );
    Value::Object(root)
}

fn list_versions(entry: &MarketListingEntry, offset: usize, limit: usize) -> Value {
    let end = offset.saturating_add(limit).min(entry.versions.len());
    let start = offset.min(entry.versions.len());
    let slice = &entry.versions[start..end];
    let next = start + slice.len();
    let mut root = Map::new();
    root.insert("name".to_owned(), json!(entry.name));
    root.insert(
        "defaultVersion".to_owned(),
        entry
            .default_version
            .as_ref()
            .map_or(Value::Null, |version| json!(version)),
    );
    root.insert(
        "versions".to_owned(),
        Value::Array(slice.iter().map(version_value).collect()),
    );
    root.insert("total".to_owned(), json!(entry.versions.len()));
    root.insert(
        "nextOffset".to_owned(),
        if next < entry.versions.len() {
            json!(next)
        } else {
            Value::Null
        },
    );
    Value::Object(root)
}

fn entry_value(entry: &MarketListingEntry) -> Value {
    let mut object = Map::new();
    object.insert("name".to_owned(), json!(entry.name));
    object.insert(
        "title".to_owned(),
        english(entry.title.as_ref()).map_or_else(|| json!(entry.name), Value::String),
    );
    if let Some(description) = english(entry.description.as_ref()) {
        object.insert("description".to_owned(), json!(description));
    }
    if let Some(author) = entry.author.as_deref().and_then(truncate_text) {
        object.insert("author".to_owned(), json!(author));
    }
    if let Some(homepage) = &entry.homepage {
        object.insert("homepage".to_owned(), json!(homepage));
    }
    if let Some(repository) = &entry.repository {
        object.insert(
            "repository".to_owned(),
            serde_json::to_value(repository).unwrap_or(Value::Null),
        );
    }
    if let Some(category) = &entry.metadata.category {
        object.insert("category".to_owned(), json!(category));
    }
    object.insert("labels".to_owned(), json!(entry.metadata.labels));
    object.insert(
        "sortKeys".to_owned(),
        serde_json::to_value(&entry.metadata.sort_keys).unwrap_or(Value::Null),
    );
    object.insert(
        "installation".to_owned(),
        serde_json::to_value(&entry.installation).unwrap_or(Value::Null),
    );
    let chosen = entry.default_version.as_ref().and_then(|version| {
        entry
            .versions
            .iter()
            .find(|candidate| &candidate.version == version)
    });
    object.insert(
        "defaultVersion".to_owned(),
        chosen.map_or(Value::Null, version_value),
    );
    object.insert("versionCount".to_owned(), json!(entry.versions.len()));
    Value::Object(object)
}

fn version_value(version: &MarketListingVersion) -> Value {
    let mut install = Map::new();
    install.insert("target".to_owned(), json!(version.install.spec));
    if let Some(registry) = &version.install.registry {
        install.insert("registry".to_owned(), json!(registry));
    }
    json!({
        "version": version.version,
        "published": iso_timestamp(version.publish_timestamp),
        "compatibility": serde_json::to_value(&version.compatibility).unwrap_or(Value::Null),
        "install": Value::Object(install),
    })
}

fn page_of(offset: Option<i64>, limit: Option<i64>) -> Result<(usize, usize), MarketToolError> {
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if offset < 0 || !(1..=100).contains(&limit) {
        return Err(MarketToolError::invalid_arguments(
            "offset must be a non-negative integer and limit must be an integer from 1 to 100",
        ));
    }
    Ok((offset as usize, limit as usize))
}

fn can_list_index(url: &str) -> bool {
    if !url.starts_with("git+") {
        return true;
    }
    normalize_index_url(url).is_ok()
}

/// English text of a market field, truncated with an ellipsis so one entry
/// cannot dominate the result.
#[must_use]
pub fn english(text: Option<&LocalizedText>) -> Option<String> {
    let value = match text? {
        LocalizedText::Plain(value) => value.as_str(),
        LocalizedText::Localized(value) => value.get("en")?.as_str(),
    };
    truncate_text(value)
}

fn truncate_text(value: &str) -> Option<String> {
    if value.encode_utf16().count() <= MAX_TEXT {
        return Some(value.to_owned());
    }
    let mut units = 0;
    let mut end = 0;
    for (index, character) in value.char_indices() {
        let width = character.len_utf16();
        if units + width > MAX_TEXT {
            break;
        }
        units += width;
        end = index + character.len_utf8();
    }
    Some(format!("{}…", &value[..end]))
}

/// The oracle's `toISOString()` for an integer Unix-second timestamp.
#[must_use]
pub fn iso_timestamp(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let within = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = within / 3_600;
    let minute = within % 3_600 / 60;
    let second = within % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to a Gregorian
/// date.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}
