//! Index source URL validation shared by `setIndexes` and the per-use check of
//! configured sources.
//!
//! Ports `packages/boot/plugin-market/src/index-url.ts` and the `sources()`
//! normalization of `index.ts`.

use dsh_plugin_market_index::parse_git_market_index_source;
use serde_json::{Value, json};
use url::Url;

/// A Remote error with its stable code and structured details.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct MarketRemoteError {
    code: &'static str,
    message: String,
    details: Value,
}

impl MarketRemoteError {
    /// Build one Remote error.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details,
        }
    }

    /// Stable machine code, such as `plugin-market/invalid-index-url`.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// Model-facing message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Structured details.
    #[must_use]
    pub fn details(&self) -> &Value {
        &self.details
    }
}

fn invalid_index_url(
    message: impl Into<String>,
    url: impl Into<String>,
    reason: &'static str,
) -> MarketRemoteError {
    MarketRemoteError::new(
        "plugin-market/invalid-index-url",
        message,
        json!({"url": url.into(), "reason": reason}),
    )
}

/// Validate and normalize one index source URL.
///
/// # Errors
///
/// `plugin-market/invalid-index-url` for an invalid HTTP(S) or Git index
/// address.
pub fn normalize_index_url(text: &str) -> Result<String, MarketRemoteError> {
    if text.trim_start().starts_with("git+") {
        return parse_git_market_index_source(text.trim())
            .map(|source| source.url)
            .map_err(|error| invalid_index_url(error.to_string(), "", "git-source"));
    }
    let Ok(url) = Url::parse(text.trim()) else {
        return Err(invalid_index_url(
            format!("Not an absolute URL: {text}"),
            text,
            "not-absolute",
        ));
    };
    if url.scheme() != "https" && url.scheme() != "http" {
        return Err(invalid_index_url(
            format!("Index URLs use http or https: {text}"),
            text,
            "scheme",
        ));
    }
    if !url.username().is_empty()
        || url.password().is_some_and(|password| !password.is_empty())
        || url.as_str().contains('#')
    {
        return Err(invalid_index_url(
            format!("Index URLs carry no credentials or fragment: {text}"),
            text,
            "credentials-or-fragment",
        ));
    }
    Ok(url.as_str().to_owned())
}

/// One configured source as written, with the refusal that makes it unusable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketIndexSource {
    /// The URL exactly as configured.
    pub url: String,
    /// Why the source cannot be fetched, or `None` when usable.
    pub error: Option<String>,
}

impl MarketIndexSource {
    /// Whether the source may be fetched.
    #[must_use]
    pub fn usable(&self) -> bool {
        self.error.is_none()
    }
}

/// The configured sources in order, each validated, with a repeated exact URL
/// counted once.
#[must_use]
pub fn index_sources(indexes: &[String]) -> Vec<MarketIndexSource> {
    let mut seen = std::collections::BTreeSet::new();
    let mut sources = Vec::with_capacity(indexes.len());
    for url in indexes {
        if !seen.insert(url.clone()) {
            continue;
        }
        sources.push(match normalize_index_url(url) {
            Ok(normalized) if normalized == *url => MarketIndexSource {
                url: url.clone(),
                error: None,
            },
            Ok(normalized) => MarketIndexSource {
                url: url.clone(),
                error: Some(format!(
                    "Index URL is not in canonical form; use {normalized}"
                )),
            },
            Err(error) => MarketIndexSource {
                url: url.clone(),
                error: Some(error.message().to_owned()),
            },
        });
    }
    sources
}

/// Normalize a new index list relative to the configured one, keeping an
/// already-configured URL as written so a client can add or remove sources
/// beside one that `listIndexes` reports as unusable.
///
/// # Errors
///
/// `plugin-market/invalid-index-url` for an invalid new URL or a repeated
/// canonical URL.
pub fn normalize_index_list(
    configured: &[String],
    urls: &[String],
) -> Result<Vec<String>, MarketRemoteError> {
    let configured: std::collections::BTreeSet<&String> = configured.iter().collect();
    let normalized = urls
        .iter()
        .map(|url| {
            if configured.contains(url) {
                Ok(url.clone())
            } else {
                normalize_index_url(url)
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let keys: Vec<String> = normalized
        .iter()
        .map(|url| Url::parse(url).map_or_else(|_| url.clone(), |url| url.as_str().to_owned()))
        .collect();
    if let Some(repeated) = keys
        .iter()
        .enumerate()
        .find(|(position, key)| {
            keys.iter().position(|candidate| candidate == *key) != Some(*position)
        })
        .map(|(_, key)| key)
    {
        return Err(invalid_index_url(
            format!("Index source listed twice: {repeated}"),
            repeated,
            "duplicate",
        ));
    }
    Ok(normalized)
}
