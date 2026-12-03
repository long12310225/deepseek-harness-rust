//! Fetches, validates, and caches configured market indexes; annotates entries
//! with the profile's installation facts.
//!
//! Ports the service half of `packages/boot/plugin-market/src/index.ts`: the
//! source list, the TTL cache with one fetch per URL shared by concurrent
//! readers, the last-read error memory, `listIndexes`, `search`, and `entry`.
//! Transport is a [`MarketFetcher`] seam so the same cache and validation run
//! over HTTP, Git, or a fixture.

use crate::detail::{
    DetailLocation, DetailReader, DetailSourceOptions, PluginDetail, detail_location,
};
use crate::listing::{InstalledBundle, MarketListingEntry, listing_of};
use crate::query::MarketQuery;
use crate::search::{MarketPage, MarketSearch};
use crate::source::{MarketRemoteError, index_sources, normalize_index_list};
use async_trait::async_trait;
use dsh_plugin_bridge::{Exemptions, PreflightError};
use dsh_plugin_detail::{
    DetailFailure, DetailFailureReason, DetailImage, NpmFileSource, language_chain,
};
use dsh_plugin_market_index::{
    LocalizedText, MarketIndex, MarketIndexMetadata, parse_market_index,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

/// Largest page `search` returns.
pub const MAX_LIMIT: usize = 100;

/// Index sources, fetch limits, and cache lifetime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketConfig {
    /// Index URLs in display order.
    pub indexes: Vec<String>,
    /// Deadline for one index request, including its body.
    pub fetch_timeout_ms: u64,
    /// Largest accepted index body in bytes.
    pub max_bytes: usize,
    /// Lifetime of a successfully read index document.
    pub cache_ttl_ms: u64,
}

impl Default for MarketConfig {
    fn default() -> Self {
        Self {
            indexes: Vec::new(),
            fetch_timeout_ms: 15_000,
            max_bytes: 128 * 1024 * 1024,
            cache_ttl_ms: 600_000,
        }
    }
}

impl MarketConfig {
    /// Register the configured index URLs in display order.
    #[must_use]
    pub fn with_indexes(mut self, indexes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.indexes = indexes.into_iter().map(Into::into).collect();
        self
    }
}

/// Wall-clock milliseconds used by the cache.
pub trait Clock: Send + Sync {
    /// Unix milliseconds.
    fn now_ms(&self) -> u64;
}

/// The system clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis() as u64)
    }
}

/// Reads one index body; the error is the reason a `fetch-failed` names.
#[async_trait]
pub trait MarketFetcher: Send + Sync {
    /// Fetch `url` under `timeout_ms`, bounded to `max_bytes`.
    async fn fetch(
        &self,
        url: &str,
        timeout_ms: u64,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, String>;
}

/// The profile facts listing annotations read.
pub trait ProfileFacts: Send + Sync {
    /// Bundles the profile manages.
    fn bundles(&self) -> Vec<InstalledBundle>;
    /// Exact-version compatibility exemptions.
    fn exemptions(&self) -> Exemptions;
    /// Running DSH version.
    fn runtime_version(&self) -> String;
}

/// A profile with no bundles and no exemptions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticProfile {
    /// Bundles the profile manages.
    pub bundles: Vec<InstalledBundle>,
    /// Exact-version exemptions.
    pub exemptions: Exemptions,
    /// Running DSH version.
    pub runtime_version: String,
}

impl Default for StaticProfile {
    fn default() -> Self {
        Self {
            bundles: Vec::new(),
            exemptions: Exemptions::new(),
            runtime_version: option_env!("DSH_RUNTIME_VERSION")
                .unwrap_or(env!("CARGO_PKG_VERSION"))
                .to_owned(),
        }
    }
}

impl ProfileFacts for StaticProfile {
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

/// One configured source and what the last read learned about it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketIndexSummary {
    /// The URL exactly as configured.
    pub url: String,
    /// Market title from the last successful read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<LocalizedText>,
    /// Market description from the last successful read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<LocalizedText>,
    /// Failure message of the last read when it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One page of a market index plus its header.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSearchResult {
    /// The configured URL.
    pub url: String,
    /// Index title.
    pub title: LocalizedText,
    /// Index description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<LocalizedText>,
    /// Index declarations.
    pub metadata: MarketIndexMetadata,
    /// When the document was fetched, in Unix milliseconds.
    pub fetched_at: u64,
    /// The page's annotated plugins.
    pub entries: Vec<MarketListingEntry>,
    /// Number of matching plugins before paging.
    pub total: usize,
    /// Offset of the next page, or null at the end.
    pub next_offset: Option<usize>,
}

/// A market operation failure: a Remote refusal or a malformed requirement.
#[derive(Debug, thiserror::Error)]
pub enum MarketError {
    /// A coded Remote refusal.
    #[error("{0}")]
    Remote(#[from] MarketRemoteError),
    /// A compatibility requirement that could not be evaluated.
    #[error("{0}")]
    Preflight(#[from] PreflightError),
}

impl MarketError {
    /// The Remote refusal, when this is one.
    #[must_use]
    pub fn remote(&self) -> Option<&MarketRemoteError> {
        match self {
            Self::Remote(error) => Some(error),
            Self::Preflight(_) => None,
        }
    }
}

struct MarketDocument {
    index: MarketIndex,
    fetched_at: u64,
}

struct CachedIndex {
    document: Arc<MarketDocument>,
    expires_at: u64,
}

/// Fetches, validates, and caches configured market indexes.
/// Mounted detail reads: the shared reader, its source settings, and the
/// repository settings its reader was built with.
#[derive(Clone)]
pub struct DetailContext {
    /// Cached document reader.
    pub reader: Arc<DetailReader>,
    /// Per-entry source settings.
    pub sources: DetailSourceOptions,
}

/// Fetches, validates, and caches configured market indexes.
pub struct PluginMarket {
    config: MarketConfig,
    fetcher: Arc<dyn MarketFetcher>,
    profile: Arc<dyn ProfileFacts>,
    clock: Arc<dyn Clock>,
    lifetime: CancellationToken,
    detail: Option<DetailContext>,
    indexes: Mutex<Vec<String>>,
    cache: Mutex<HashMap<String, CachedIndex>>,
    errors: Mutex<HashMap<String, String>>,
    gates: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl PluginMarket {
    /// Build the service over one fetcher and profile.
    #[must_use]
    pub fn new(
        config: MarketConfig,
        fetcher: Arc<dyn MarketFetcher>,
        profile: Arc<dyn ProfileFacts>,
    ) -> Self {
        let indexes = config.indexes.clone();
        Self {
            config,
            fetcher,
            profile,
            clock: Arc::new(SystemClock),
            lifetime: CancellationToken::new(),
            detail: None,
            indexes: Mutex::new(indexes),
            cache: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
        }
    }

    /// Replace the clock, primarily for tests.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Mount detail reads over one reader and its source settings.
    #[must_use]
    pub fn with_detail(mut self, context: DetailContext) -> Self {
        self.detail = Some(context);
        self
    }

    /// The configured index sources in display order.
    #[must_use]
    pub fn indexes(&self) -> Vec<String> {
        self.indexes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Normalize a new source list against the configured one.
    ///
    /// # Errors
    ///
    /// `plugin-market/invalid-index-url` for an invalid new URL or a repeated
    /// canonical URL.
    pub fn normalize_indexes(&self, urls: &[String]) -> Result<Vec<String>, MarketRemoteError> {
        let configured = self.indexes();
        normalize_index_list(&configured, urls)
    }

    /// Replace the configured index sources with an already normalized list.
    /// The caller persists the list before calling this.
    pub fn set_indexes(&self, urls: Vec<String>) {
        *self.indexes.lock().unwrap_or_else(PoisonError::into_inner) = urls;
    }

    /// Stop the service and refuse in-flight reads with `Plugin market
    /// disposed`.
    pub fn dispose(&self) {
        self.lifetime.cancel();
    }

    /// Whether the service was disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.lifetime.is_cancelled()
    }

    /// The configured sources without fetching them.
    #[must_use]
    pub fn list_indexes(&self) -> Vec<MarketIndexSummary> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let errors = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        index_sources(&self.indexes())
            .into_iter()
            .map(|source| {
                let index = cache.get(&source.url).map(|cached| &cached.document.index);
                let error = source.error.or_else(|| errors.get(&source.url).cloned());
                MarketIndexSummary {
                    url: source.url,
                    title: index.map(|index| index.title.clone()),
                    description: index.and_then(|index| index.description.clone()),
                    error,
                }
            })
            .collect()
    }

    /// Return one page of a configured index that matches a query.
    ///
    /// # Errors
    ///
    /// `plugin-market/invalid-query`, `unknown-index`, `invalid-index-url`,
    /// `fetch-failed`, or `invalid-index`, or a malformed compatibility
    /// requirement from the profile's runtime version.
    pub async fn search(
        &self,
        url: &str,
        query: &MarketQuery,
        refresh: bool,
        fetched_at: Option<u64>,
    ) -> Result<MarketSearchResult, MarketError> {
        if query.limit < 1 || query.limit > MAX_LIMIT {
            return Err(MarketRemoteError::new(
                "plugin-market/invalid-query",
                format!("limit must be an integer from 1 to {MAX_LIMIT}"),
                json!({"field": "limit", "reason": "range"}),
            )
            .into());
        }
        let document = self.document(url, refresh, fetched_at).await?;
        let page: MarketPage<'_> = MarketSearch::new(&document.index).select(query);
        let entries = self.annotate(&page)?;
        Ok(MarketSearchResult {
            url: url.to_owned(),
            title: document.index.title.clone(),
            description: document.index.description.clone(),
            metadata: document.index.metadata.clone(),
            fetched_at: document.fetched_at,
            entries,
            total: page.total,
            next_offset: page.next_offset,
        })
    }

    /// Read one plugin of a configured index, or `None` when unlisted.
    ///
    /// # Errors
    ///
    /// The document failures of [`Self::search`].
    pub async fn entry(
        &self,
        url: &str,
        name: &str,
    ) -> Result<Option<MarketListingEntry>, MarketError> {
        let document = self.document(url, false, None).await?;
        let Some(plugin) = document
            .index
            .plugins
            .iter()
            .find(|plugin| plugin.name == name)
        else {
            return Ok(None);
        };
        Ok(Some(self.annotate_plugin(plugin)?))
    }

    /// The configured detail cache lifetime in milliseconds.
    #[must_use]
    pub fn cache_ttl_ms(&self) -> u64 {
        self.config.cache_ttl_ms
    }

    /// Read one image beside a previously read detail document.
    ///
    /// # Errors
    ///
    /// A [`DetailFailure`] when no detail reader is mounted or the image source
    /// fails.
    pub async fn detail_image(
        &self,
        document: &str,
        path: &str,
    ) -> Result<Option<DetailImage>, DetailFailure> {
        let Some(detail) = &self.detail else {
            return Err(DetailFailure::new(
                DetailFailureReason::Invalid,
                "detail reads are not configured",
            ));
        };
        detail
            .reader
            .image(document, path, Some(&self.lifetime))
            .await
    }

    /// Read one listed version's detail document.
    ///
    /// # Errors
    ///
    /// `plugin-market/unknown-plugin` for an unlisted name/version,
    /// `plugin-market/invalid-query` for a malformed language,
    /// `plugin-market/detail-unavailable` when detail reads are not mounted or
    /// the source fails.
    pub async fn read_entry_detail(
        &self,
        url: &str,
        name: &str,
        version: &str,
        language: &str,
        refresh: bool,
        preferred_npm_sources: &[NpmFileSource],
    ) -> Result<PluginDetail, MarketError> {
        let document = self.document(url, false, None).await?;
        let Some(plugin) = document
            .index
            .plugins
            .iter()
            .find(|candidate| candidate.name == name)
        else {
            return Err(unknown_plugin(url, name, version));
        };
        let Some(listed) = plugin
            .versions
            .iter()
            .find(|candidate| candidate.version == version)
        else {
            return Err(unknown_plugin(url, name, version));
        };
        let languages = language_chain(language).map_err(|error| {
            MarketRemoteError::new(
                "plugin-market/invalid-query",
                error.message,
                json!({"field": "language", "reason": "format"}),
            )
        })?;
        let Some(detail) = &self.detail else {
            return Err(MarketRemoteError::new(
                "plugin-market/detail-unavailable",
                "detail reads are not configured",
                json!({"reason": "unavailable"}),
            )
            .into());
        };
        let sources = DetailSourceOptions {
            repository: detail.sources.repository.clone(),
            npm_sources: detail.sources.npm_sources.clone(),
            preferred_npm_sources: preferred_npm_sources.to_vec(),
        };
        let location: DetailLocation = detail_location(plugin, listed, &sources);
        detail
            .reader
            .read(&location, &languages, refresh, Some(&self.lifetime))
            .await
            .map_err(detail_failure)
    }

    fn annotate(&self, page: &MarketPage<'_>) -> Result<Vec<MarketListingEntry>, MarketError> {
        page.entries
            .iter()
            .map(|plugin| self.annotate_plugin(plugin))
            .collect()
    }

    fn annotate_plugin(
        &self,
        plugin: &dsh_plugin_market_index::MarketPlugin,
    ) -> Result<MarketListingEntry, MarketError> {
        Ok(listing_of(
            plugin,
            &self.profile.bundles(),
            &self.profile.exemptions(),
            &self.profile.runtime_version(),
        )?)
    }

    async fn document(
        &self,
        url: &str,
        refresh: bool,
        fetched_at: Option<u64>,
    ) -> Result<Arc<MarketDocument>, MarketError> {
        let source = index_sources(&self.indexes())
            .into_iter()
            .find(|source| source.url == url);
        let Some(source) = source else {
            return Err(MarketRemoteError::new(
                "plugin-market/unknown-index",
                format!("Not a configured index source: {url}"),
                json!({"url": url}),
            )
            .into());
        };
        if let Some(error) = source.error {
            return Err(MarketRemoteError::new(
                "plugin-market/invalid-index-url",
                error,
                json!({"url": url, "reason": "configured"}),
            )
            .into());
        }
        if !refresh && let Some(document) = self.usable(url, self.clock.now_ms(), fetched_at) {
            return Ok(document);
        }
        let gate = self.gate(url);
        let _guard = self.acquire(url, gate).await?;
        // A concurrent non-refresh read waited on the gate; its fetch is now
        // cached and this read shares it. A refresh read deliberately fetches
        // again after the gate.
        if !refresh && let Some(document) = self.usable(url, self.clock.now_ms(), fetched_at) {
            return Ok(document);
        }
        self.fetch_document(url).await
    }

    fn usable(&self, url: &str, now: u64, fetched_at: Option<u64>) -> Option<Arc<MarketDocument>> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let cached = cache.get(url)?;
        if cached.expires_at > now || Some(cached.document.fetched_at) == fetched_at {
            Some(cached.document.clone())
        } else {
            None
        }
    }

    fn previous_fetched_at(&self, url: &str) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .map_or(0, |cached| cached.document.fetched_at)
    }

    async fn acquire(
        &self,
        url: &str,
        gate: Arc<AsyncMutex<()>>,
    ) -> Result<OwnedMutexGuard<()>, MarketError> {
        tokio::select! {
            biased;
            () = self.lifetime.cancelled() => Err(self.fetch_failure(url, "Plugin market disposed")),
            guard = gate.lock_owned() => Ok(guard),
        }
    }

    fn gate(&self, url: &str) -> Arc<AsyncMutex<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        gates
            .entry(url.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    async fn fetch_document(&self, url: &str) -> Result<Arc<MarketDocument>, MarketError> {
        let bytes = self
            .fetcher
            .fetch(
                url,
                self.config.fetch_timeout_ms,
                self.config.max_bytes,
                Some(&self.lifetime),
            )
            .await
            .map_err(|reason| self.fetch_failure(url, reason))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| self.invalid_index(url, "$", error.to_string()))?;
        let index = parse_market_index(&value, url)
            .map_err(|error| self.invalid_index(url, &error.path, error.reason))?;
        let fetched_at = self
            .clock
            .now_ms()
            .max(self.previous_fetched_at(url).saturating_add(1));
        let document = Arc::new(MarketDocument { index, fetched_at });
        if self.configured(url) {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                url.to_owned(),
                CachedIndex {
                    document: document.clone(),
                    expires_at: self.clock.now_ms().saturating_add(self.config.cache_ttl_ms),
                },
            );
            drop(cache);
            self.errors
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(url);
        }
        Ok(document)
    }

    fn configured(&self, url: &str) -> bool {
        index_sources(&self.indexes())
            .into_iter()
            .any(|source| source.url == url && source.usable())
    }

    fn fetch_failure(&self, url: &str, reason: impl Into<String>) -> MarketError {
        let reason = reason.into();
        let message = format!("Could not fetch {url}: {reason}");
        self.record_error(url, &message);
        MarketRemoteError::new(
            "plugin-market/fetch-failed",
            message,
            json!({"url": url, "reason": reason}),
        )
        .into()
    }

    fn invalid_index(&self, url: &str, path: &str, reason: impl Into<String>) -> MarketError {
        let reason = reason.into();
        let message = format!("{url}: {path} {reason}");
        self.record_error(url, &message);
        MarketRemoteError::new(
            "plugin-market/invalid-index",
            message,
            json!({"url": url, "path": path, "reason": reason}),
        )
        .into()
    }

    fn record_error(&self, url: &str, message: &str) {
        if self.configured(url) {
            self.errors
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(url.to_owned(), message.to_owned());
        }
    }
}

fn unknown_plugin(url: &str, name: &str, version: &str) -> MarketError {
    MarketRemoteError::new(
        "plugin-market/unknown-plugin",
        format!("{url} lists no {name}@{version}"),
        json!({"name": name, "version": version}),
    )
    .into()
}

fn detail_failure(error: DetailFailure) -> MarketError {
    let reason = match error.reason {
        DetailFailureReason::TooLarge => "too-large",
        DetailFailureReason::Network => "network",
        DetailFailureReason::Denied => "denied",
        DetailFailureReason::GitUnavailable => "git-unavailable",
        DetailFailureReason::Invalid => "invalid",
    };
    MarketRemoteError::new(
        "plugin-market/detail-unavailable",
        error.message,
        json!({"reason": reason}),
    )
    .into()
}
