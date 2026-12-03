//! Plugin market index format 1: JSON validation, relative icon resolution,
//! and install arguments.
//!
//! Ports `packages/util/plugin-market-index/src/index.ts`. Members the format
//! does not define are ignored and dropped.

use crate::error::MarketIndexError;
use crate::types::{
    LocalizedText, MarketDeclaration, MarketEngines, MarketIndex, MarketIndexMetadata,
    MarketInstallTarget, MarketPlugin, MarketPluginMetadata, MarketRepository,
    MarketSortKeyDeclaration, MarketSource, MarketVersion, SortOrder,
};
use semver::{Version, VersionReq};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

/// Largest decoded payload of an inline `data:` icon, in bytes.
pub const MAX_INLINE_ICON_BYTES: usize = 32 * 1024;

const PACKAGE_NAME_MAX_LENGTH: usize = 214;
const MAX_PUBLISH_TIMESTAMP: f64 = 1e11;

fn fail<T>(path: &str, reason: impl Into<String>) -> Result<T, MarketIndexError> {
    Err(MarketIndexError::new(path, reason))
}

fn object_at<'a>(value: &'a Value, path: &str) -> Result<&'a Map<String, Value>, MarketIndexError> {
    value
        .as_object()
        .ok_or_else(|| MarketIndexError::new(path, "must be an object"))
}

fn string_at(value: &Value, path: &str) -> Result<String, MarketIndexError> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Ok(text.clone()),
        _ => fail(path, "must be a string with a non-whitespace character"),
    }
}

fn optional<T>(
    object: &Map<String, Value>,
    key: &str,
    path: &str,
    read: impl Fn(&Value, &str) -> Result<T, MarketIndexError>,
) -> Result<Option<T>, MarketIndexError> {
    object
        .get(key)
        .map(|value| read(value, &format!("{path}.{key}")))
        .transpose()
}

fn language_id(value: &str) -> bool {
    let mut parts = value.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    (2..=8).contains(&first.len())
        && first.bytes().all(|byte| byte.is_ascii_lowercase())
        && parts.all(|part| {
            (1..=8).contains(&part.len())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn localized_text(value: &Value, path: &str) -> Result<LocalizedText, MarketIndexError> {
    if let Value::String(text) = value {
        return Ok(LocalizedText::Plain(string_at(
            &Value::String(text.clone()),
            path,
        )?));
    }
    let object = object_at(value, path)?;
    let mut text = BTreeMap::new();
    for (language, member) in object {
        if !language_id(language) {
            return fail(
                &format!("{path}.{language}"),
                "must be keyed by a lowercase language id",
            );
        }
        text.insert(
            language.clone(),
            string_at(member, &format!("{path}.{language}"))?,
        );
    }
    if !text.contains_key("en") {
        return fail(path, "must contain en");
    }
    Ok(LocalizedText::Localized(text))
}

fn declarations<T>(
    value: &Value,
    path: &str,
    read: impl Fn(&Map<String, Value>, &str) -> Result<T, MarketIndexError>,
) -> Result<BTreeMap<String, T>, MarketIndexError> {
    let object = object_at(value, path)?;
    let mut result = BTreeMap::new();
    for (id, member) in object {
        if id.is_empty() {
            return fail(path, "must not declare an empty id");
        }
        let at = format!("{path}.{id}");
        result.insert(id.clone(), read(object_at(member, &at)?, &at)?);
    }
    Ok(result)
}

fn declaration(
    object: &Map<String, Value>,
    path: &str,
) -> Result<MarketDeclaration, MarketIndexError> {
    Ok(MarketDeclaration {
        title: localized_text(
            object.get("title").ok_or_else(|| {
                MarketIndexError::new(format!("{path}.title"), "must be an object")
            })?,
            &format!("{path}.title"),
        )?,
    })
}

fn sort_key_declaration(
    object: &Map<String, Value>,
    path: &str,
) -> Result<MarketSortKeyDeclaration, MarketIndexError> {
    let order = match object.get("order") {
        Some(Value::String(value)) if value == "asc" => SortOrder::Asc,
        Some(Value::String(value)) if value == "desc" => SortOrder::Desc,
        _ => return fail(&format!("{path}.order"), "must be \"asc\" or \"desc\""),
    };
    let title = object
        .get("title")
        .ok_or_else(|| MarketIndexError::new(format!("{path}.title"), "must be an object"))?;
    Ok(MarketSortKeyDeclaration {
        title: localized_text(title, &format!("{path}.title"))?,
        order,
    })
}

fn index_metadata(
    value: Option<&Value>,
    path: &str,
) -> Result<MarketIndexMetadata, MarketIndexError> {
    let Some(value) = value else {
        return Ok(MarketIndexMetadata::default());
    };
    let object = object_at(value, path)?;
    Ok(MarketIndexMetadata {
        categories: optional(object, "categories", path, |member, at| {
            declarations(member, at, declaration)
        })?
        .unwrap_or_default(),
        labels: optional(object, "labels", path, |member, at| {
            declarations(member, at, declaration)
        })?
        .unwrap_or_default(),
        sort_keys: optional(object, "sortKeys", path, |member, at| {
            declarations(member, at, sort_key_declaration)
        })?
        .unwrap_or_default(),
    })
}

fn declared_id<T>(
    value: &Value,
    path: &str,
    declared: &BTreeMap<String, T>,
) -> Result<String, MarketIndexError> {
    let id = string_at(value, path)?;
    if !declared.contains_key(&id) {
        return fail(path, format!("references undeclared id {}", quote(&id)));
    }
    Ok(id)
}

fn plugin_metadata(
    value: Option<&Value>,
    path: &str,
    index: &MarketIndexMetadata,
) -> Result<MarketPluginMetadata, MarketIndexError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(MarketPluginMetadata::default());
    };
    let object = object_at(value, path)?;
    let field = |key: &str| match object.get(key) {
        Some(Value::Null) | None => Ok(None),
        Some(member) => Ok(Some((member.clone(), format!("{path}.{key}")))),
    };
    let category = match field("category")? {
        Some((member, at)) => Some(declared_id(&member, &at, &index.categories)?),
        None => None,
    };
    let keywords = match field("keywords")? {
        Some((member, at)) => {
            let Value::Array(values) = member else {
                return fail(&at, "must be an array");
            };
            values
                .iter()
                .enumerate()
                .map(|(position, keyword)| match keyword {
                    Value::String(text) => Ok(text.clone()),
                    _ => fail(&format!("{at}[{position}]"), "must be a string"),
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        None => Vec::new(),
    };
    let labels = match field("labels")? {
        Some((member, at)) => {
            let Value::Array(values) = member else {
                return fail(&at, "must be an array");
            };
            let mut seen = BTreeSet::new();
            let mut ids = Vec::with_capacity(values.len());
            for (position, label) in values.iter().enumerate() {
                let id = declared_id(label, &format!("{at}[{position}]"), &index.labels)?;
                if !seen.insert(id.clone()) {
                    return fail(&at, "must not repeat a label");
                }
                ids.push(id);
            }
            ids
        }
        None => Vec::new(),
    };
    let sort_keys = match field("sortKeys")? {
        Some((member, at)) => {
            let object = object_at(&member, &at)?;
            let mut values = BTreeMap::new();
            for (id, sort_value) in object {
                declared_id(
                    &Value::String(id.clone()),
                    &format!("{at}.{id}"),
                    &index.sort_keys,
                )?;
                if sort_value.is_null() {
                    continue;
                }
                let Some(number) = sort_value.as_f64().filter(|value| value.is_finite()) else {
                    return fail(&format!("{at}.{id}"), "must be a finite number");
                };
                values.insert(id.clone(), number);
            }
            values
        }
        None => BTreeMap::new(),
    };
    Ok(MarketPluginMetadata {
        category,
        keywords,
        labels,
        sort_keys,
    })
}

fn http_url(value: &Value, path: &str, protocols: &[&str]) -> Result<Url, MarketIndexError> {
    let text = string_at(value, path)?;
    let Ok(url) = Url::parse(&text) else {
        return fail(path, "must be an absolute URL");
    };
    let scheme = format!("{}:", url.scheme());
    if !protocols.contains(&scheme.as_str()) {
        return fail(path, format!("must use {}", protocols.join(" or ")));
    }
    if !url.username().is_empty() || url.password().is_some_and(|password| !password.is_empty()) {
        return fail(path, "must not contain credentials");
    }
    if url.as_str().contains('?') || url.as_str().contains('#') {
        return fail(path, "must not contain a query or fragment");
    }
    Ok(url)
}

fn homepage_url(value: &Value, path: &str) -> Result<String, MarketIndexError> {
    let text = string_at(value, path)?;
    let Ok(url) = Url::parse(&text) else {
        return fail(path, "must be an absolute URL");
    };
    if url.scheme() != "https" && url.scheme() != "http" {
        return fail(path, "must use https: or http:");
    }
    Ok(url.as_str().to_owned())
}

fn git_url(value: &Value, path: &str) -> Result<String, MarketIndexError> {
    let url = http_url(value, path, &["https:"])?;
    let href = url.as_str();
    if href != string_at(value, path)? {
        return fail(path, "must be a canonical URL");
    }
    let pathname = url.path().strip_prefix('/').unwrap_or(url.path());
    let segments: Vec<&str> = pathname.split('/').collect();
    if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
        return fail(
            path,
            "must name a repository with at least two path segments",
        );
    }
    let lowered = pathname.to_ascii_lowercase();
    if lowered.ends_with(".tgz") || lowered.ends_with(".tar.gz") {
        return fail(path, "must name a repository, not a tarball");
    }
    Ok(href.to_owned())
}

fn package_path(value: &Value, path: &str) -> Result<String, MarketIndexError> {
    let text = string_at(value, path)?;
    let valid = text.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._@+-".contains(&byte))
    });
    if !valid {
        return fail(
            path,
            "must be a relative directory of letters, digits, and ._@+- segments without . or ..",
        );
    }
    Ok(text)
}

fn repository(value: &Value, path: &str) -> Result<MarketRepository, MarketIndexError> {
    let object = object_at(value, path)?;
    let url = http_url(
        object.get("url").ok_or_else(|| {
            MarketIndexError::new(format!("{path}.url"), "must be an absolute URL")
        })?,
        &format!("{path}.url"),
        &["https:", "http:"],
    )?
    .as_str()
    .to_owned();
    let directory = optional(object, "directory", path, package_path)?;
    Ok(MarketRepository { url, directory })
}

fn source(value: &Value, path: &str) -> Result<MarketSource, MarketIndexError> {
    let object = object_at(value, path)?;
    match object.get("type").and_then(Value::as_str) {
        Some("npm") => {
            let registry = optional(object, "registry", path, |member, at| {
                Ok(http_url(member, at, &["https:", "http:"])?
                    .as_str()
                    .to_owned())
            })?;
            Ok(MarketSource::Npm { registry })
        }
        Some("git") => {
            let commit = string_at(
                object.get("commit").ok_or_else(|| {
                    MarketIndexError::new(
                        format!("{path}.commit"),
                        "must be a string with a non-whitespace character",
                    )
                })?,
                &format!("{path}.commit"),
            )?;
            if commit.len() != 40
                || !commit
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return fail(
                    &format!("{path}.commit"),
                    "must be a lowercase 40-hex-digit commit SHA",
                );
            }
            let url = git_url(
                object.get("url").ok_or_else(|| {
                    MarketIndexError::new(
                        format!("{path}.url"),
                        "must be a string with a non-whitespace character",
                    )
                })?,
                &format!("{path}.url"),
            )?;
            let package_dir = optional(object, "path", path, package_path)?;
            Ok(MarketSource::Git {
                url,
                commit,
                path: package_dir,
            })
        }
        _ => fail(&format!("{path}.type"), "must be \"npm\" or \"git\""),
    }
}

fn valid_dsh_range(range: &str) -> bool {
    // The oracle validates with node-semver, whose grammar allows spaces
    // between comparators, hyphen ranges, and `||` alternatives. The Rust
    // `semver` crate uses commas, so normalize the JS forms before asking it.
    range
        .split("||")
        .all(|branch| valid_and_range(branch.trim()))
}

fn valid_and_range(branch: &str) -> bool {
    if branch.is_empty() {
        return false;
    }
    if VersionReq::parse(branch).is_ok() {
        return true;
    }
    if let Some((low, high)) = branch.split_once(" - ") {
        return Version::parse(low.trim()).is_ok() && Version::parse(high.trim()).is_ok();
    }
    let normalized = branch.split_whitespace().collect::<Vec<_>>().join(", ");
    VersionReq::parse(&normalized).is_ok()
}

fn engines(value: &Value, path: &str) -> Result<MarketEngines, MarketIndexError> {
    let object = object_at(value, path)?;
    let dsh = optional(object, "dsh", path, |member, at| {
        let range = string_at(member, at)?;
        if range.starts_with("workspace:") {
            return fail(at, "must not be a workspace: range");
        }
        if !valid_dsh_range(&range) {
            return fail(at, "must be a SemVer range");
        }
        Ok(range)
    })?;
    Ok(MarketEngines { dsh })
}

fn origin(url: &Url) -> Option<(String, String, Option<u16>)> {
    if matches!(url.scheme(), "https" | "http" | "ws" | "wss") {
        Some((
            url.scheme().to_owned(),
            url.host_str()?.to_owned(),
            url.port_or_known_default(),
        ))
    } else {
        None
    }
}

fn icon(value: &Value, path: &str, index: &Url) -> Result<String, MarketIndexError> {
    let text = string_at(value, path)?;
    if text.starts_with("data:") {
        let Some(payload) = data_icon(&text) else {
            return fail(path, "must be a base64 SVG, PNG, JPEG, or WebP data URL");
        };
        let bytes = payload.len() / 4 * 3
            - if payload.ends_with("==") {
                2
            } else if payload.ends_with('=') {
                1
            } else {
                0
            };
        if bytes > MAX_INLINE_ICON_BYTES {
            return fail(
                path,
                format!(
                    "must not exceed {} KiB of decoded bytes",
                    MAX_INLINE_ICON_BYTES / 1024
                ),
            );
        }
        return Ok(text);
    }
    if index.scheme().starts_with("git+") && Url::parse(&text).is_err() {
        return fail(
            path,
            "Git indexes require an absolute HTTPS or inline icon URL",
        );
    }
    let Ok(resolved) = index.join(&text) else {
        return fail(path, "must be a URL reference");
    };
    if resolved.scheme() != "https"
        && (origin(&resolved).is_none() || origin(&resolved) != origin(index))
    {
        return fail(path, "must resolve to https or the index origin");
    }
    Ok(resolved.as_str().to_owned())
}

fn data_icon(text: &str) -> Option<&str> {
    let rest = text
        .strip_prefix("data:image/svg+xml;base64,")
        .or_else(|| text.strip_prefix("data:image/png;base64,"))
        .or_else(|| text.strip_prefix("data:image/jpeg;base64,"))
        .or_else(|| text.strip_prefix("data:image/webp;base64,"))?;
    if rest.is_empty() || !base64(rest) {
        return None;
    }
    Some(rest)
}

fn base64(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return false;
    }
    let (body, padding) = match bytes {
        [.., b'=', b'='] => (&bytes[..bytes.len() - 2], 2),
        [.., b'='] => (&bytes[..bytes.len() - 1], 1),
        _ => (bytes, 0),
    };
    body.iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
        && padding <= 2
}

fn exact_semver(value: &str) -> bool {
    Version::parse(value).is_ok()
        && !value.starts_with('v')
        && !value.contains('^')
        && !value.contains('~')
}

fn market_version(value: &Value, path: &str) -> Result<MarketVersion, MarketIndexError> {
    let object = object_at(value, path)?;
    let version = string_at(
        object.get("version").ok_or_else(|| {
            MarketIndexError::new(
                format!("{path}.version"),
                "must be a string with a non-whitespace character",
            )
        })?,
        &format!("{path}.version"),
    )?;
    if !exact_semver(&version) {
        return fail(
            &format!("{path}.version"),
            "must be an exact SemVer version",
        );
    }
    let timestamp_path = format!("{path}.publishTimestamp");
    let publish_timestamp = match object.get("publishTimestamp") {
        Some(Value::Number(number)) => {
            let Some(value) = number.as_f64() else {
                return fail(
                    &timestamp_path,
                    "must be an integer number of Unix seconds in [0, 10^11)",
                );
            };
            if !number.is_i64() && !number.is_u64() {
                return fail(
                    &timestamp_path,
                    "must be an integer number of Unix seconds in [0, 10^11)",
                );
            }
            if !(0.0..MAX_PUBLISH_TIMESTAMP).contains(&value) {
                return fail(
                    &timestamp_path,
                    "must be an integer number of Unix seconds in [0, 10^11)",
                );
            }
            value as i64
        }
        _ => {
            return fail(
                &timestamp_path,
                "must be an integer number of Unix seconds in [0, 10^11)",
            );
        }
    };
    Ok(MarketVersion {
        version,
        publish_timestamp,
        source: source(
            object.get("source").ok_or_else(|| {
                MarketIndexError::new(format!("{path}.source"), "must be an object")
            })?,
            &format!("{path}.source"),
        )?,
        engines: optional(object, "engines", path, engines)?.unwrap_or_default(),
    })
}

fn versions(value: &Value, path: &str) -> Result<Vec<MarketVersion>, MarketIndexError> {
    let Value::Array(values) = value else {
        return fail(path, "must be a non-empty array");
    };
    if values.is_empty() {
        return fail(path, "must be a non-empty array");
    }
    let mut seen = BTreeSet::new();
    let mut parsed = Vec::with_capacity(values.len());
    for (position, member) in values.iter().enumerate() {
        let at = format!("{path}[{position}]");
        let entry = market_version(member, &at)?;
        if !seen.insert(entry.version.clone()) {
            return fail(
                &format!("{at}.version"),
                format!("duplicates {}", entry.version),
            );
        }
        parsed.push(entry);
    }
    parsed.sort_by(|left, right| {
        let left = Version::parse(&left.version);
        let right = Version::parse(&right.version);
        match (left, right) {
            (Ok(left), Ok(right)) => right.cmp(&left),
            _ => std::cmp::Ordering::Equal,
        }
    });
    Ok(parsed)
}

fn package_name(value: &Value, path: &str) -> Result<String, MarketIndexError> {
    let name = string_at(value, path)?;
    let segment = |segment: &str| {
        !segment.is_empty()
            && segment
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            && segment.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._~-".contains(&byte)
            })
    };
    let valid = if let Some(rest) = name.strip_prefix('@') {
        let mut parts = rest.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(scope), Some(package), None) => segment(scope) && segment(package),
            _ => false,
        }
    } else {
        !name.contains('/') && segment(&name)
    };
    if name.len() > PACKAGE_NAME_MAX_LENGTH || !valid {
        return fail(path, "must be a valid npm package name");
    }
    Ok(name)
}

fn plugin(
    value: &Value,
    path: &str,
    index: &MarketIndexMetadata,
    index_url: &Url,
) -> Result<MarketPlugin, MarketIndexError> {
    let object = object_at(value, path)?;
    let name = package_name(
        object.get("name").ok_or_else(|| {
            MarketIndexError::new(
                format!("{path}.name"),
                "must be a string with a non-whitespace character",
            )
        })?,
        &format!("{path}.name"),
    )?;
    Ok(MarketPlugin {
        name,
        title: optional(object, "title", path, localized_text)?,
        description: optional(object, "description", path, localized_text)?,
        icon: optional(object, "icon", path, |member, at| {
            icon(member, at, index_url)
        })?,
        author: optional(object, "author", path, string_at)?,
        homepage: optional(object, "homepage", path, homepage_url)?,
        repository: optional(object, "repository", path, repository)?,
        metadata: plugin_metadata(object.get("metadata"), &format!("{path}.metadata"), index)?,
        versions: versions(
            object.get("versions").ok_or_else(|| {
                MarketIndexError::new(format!("{path}.versions"), "must be a non-empty array")
            })?,
            &format!("{path}.versions"),
        )?,
    })
}

/// Validate a parsed format-1 index against the absolute URL it was read from.
///
/// # Errors
///
/// The first violated rule, naming the offending JSON path.
pub fn parse_market_index(value: &Value, index_url: &str) -> Result<MarketIndex, MarketIndexError> {
    let Ok(url) = Url::parse(index_url) else {
        return fail(
            "$",
            format!("index URL {} must be an absolute URL", quote(index_url)),
        );
    };
    let object = object_at(value, "$")?;
    if object.get("format").and_then(Value::as_f64) != Some(1.0) {
        return fail("$.format", "must be 1");
    }
    let metadata = index_metadata(object.get("metadata"), "$.metadata")?;
    let Some(Value::Array(entries)) = object.get("plugins") else {
        return fail("$.plugins", "must be an array");
    };
    let mut names = BTreeSet::new();
    let mut plugins = Vec::with_capacity(entries.len());
    for (position, entry) in entries.iter().enumerate() {
        let parsed = plugin(entry, &format!("$.plugins[{position}]"), &metadata, &url)?;
        if !names.insert(parsed.name.clone()) {
            return fail(
                &format!("$.plugins[{position}].name"),
                format!("duplicates {}", parsed.name),
            );
        }
        plugins.push(parsed);
    }
    let title = localized_text(
        object.get("title").ok_or_else(|| {
            MarketIndexError::new(
                "$.title",
                "must be a string with a non-whitespace character",
            )
        })?,
        "$.title",
    )?;
    Ok(MarketIndex {
        format: 1,
        title,
        description: optional(object, "description", "$", localized_text)?,
        metadata,
        plugins,
    })
}

/// Build the arguments that install one exact version.
#[must_use]
pub fn market_install_target(name: &str, version: &MarketVersion) -> MarketInstallTarget {
    match &version.source {
        MarketSource::Npm { registry } => MarketInstallTarget {
            spec: format!("{name}@{}", version.version),
            registry: registry.clone(),
        },
        MarketSource::Git { url, commit, path } => {
            let repository = if url.ends_with(".git") {
                url.clone()
            } else {
                format!("{url}.git")
            };
            let path = path
                .as_ref()
                .map_or_else(String::new, |path| format!("&path:/{path}"));
            MarketInstallTarget {
                spec: format!("git+{repository}#{commit}{path}"),
                registry: None,
            }
        }
    }
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}
