//! The `pluginMarket` Remote namespace: the configured index sources and the
//! paged search the client UI calls.
//!
//! Ported from the pinned oracle's `@deepseek-ai/dsh-plugin-market`. The port
//! serves `listIndexes`, `search`, `readEntryDetail`, and `setIndexes` over a
//! mounted [`PluginMarket`]; a deployment that mounts no market answers
//! `gateway/invocation-unavailable`, and `setIndexes` answers
//! `plugin-market/settings-unavailable` unless the host mounts a settings
//! namespace for the source list.

use crate::rpc::RpcFailure;
use crate::settings_view::{SettingsView, SettingsWrite};
use dsh_plugin_detail::{DetailFailure, DetailImage};
use dsh_plugin_market::{MarketError, MarketQuery, NpmFileSource, PluginMarket};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// The market service endpoint namespace.
pub const MARKET_METHODS: &[crate::rpc::MethodSpec] = &[
    crate::rpc::MethodSpec {
        endpoint: "pluginMarket/listIndexes",
        parameters: &[],
        required: &[],
        stream: false,
    },
    crate::rpc::MethodSpec {
        endpoint: "pluginMarket/search",
        parameters: &["url", "query"],
        required: &["url", "query"],
        stream: false,
    },
    crate::rpc::MethodSpec {
        endpoint: "pluginMarket/readEntryDetail",
        parameters: &["url", "name", "version", "language", "options"],
        required: &["url", "name", "version", "language"],
        stream: false,
    },
    crate::rpc::MethodSpec {
        endpoint: "pluginMarket/setIndexes",
        parameters: &["urls"],
        required: &["urls"],
        stream: false,
    },
];

/// The `pluginMarket` namespace this host serves.
#[derive(Clone)]
pub struct MarketApi {
    market: Option<Arc<PluginMarket>>,
    settings: Option<MarketSettings>,
}

/// The settings namespace `setIndexes` writes.
#[derive(Clone)]
struct MarketSettings {
    view: SettingsView,
    ns: String,
}

impl std::fmt::Debug for MarketApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MarketApi")
            .field("mounted", &self.market.is_some())
            .field("settings", &self.settings.is_some())
            .finish()
    }
}

impl MarketApi {
    /// A deployment that mounts no market.
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            market: None,
            settings: None,
        }
    }

    /// Mount the market over one service.
    #[must_use]
    pub fn with_market(market: Arc<PluginMarket>) -> Self {
        Self {
            market: Some(market),
            settings: None,
        }
    }

    /// Let `setIndexes` persist the source list in one settings namespace.
    #[must_use]
    pub fn with_settings(mut self, view: SettingsView, ns: impl Into<String>) -> Self {
        self.settings = Some(MarketSettings {
            view,
            ns: ns.into(),
        });
        self
    }

    /// Whether a market is mounted.
    #[must_use]
    pub fn mounted(&self) -> bool {
        self.market.is_some()
    }

    /// Read one image beside a detail document served by the mounted market.
    ///
    /// # Errors
    ///
    /// The mounted market's detail failure, or an invalid-source refusal when
    /// no market or detail reader is mounted.
    pub async fn detail_image(
        &self,
        document: &str,
        path: &str,
    ) -> Result<Option<DetailImage>, DetailFailure> {
        let Some(market) = &self.market else {
            return Err(DetailFailure::new(
                dsh_plugin_detail::DetailFailureReason::Invalid,
                "detail reads are not configured",
            ));
        };
        market.detail_image(document, path).await
    }

    /// The `Cache-Control` header value for a successful detail image.
    #[must_use]
    pub fn detail_cache_control(&self) -> String {
        match &self.market {
            Some(market) => format!("private, max-age={}", market.cache_ttl_ms().div_ceil(1000)),
            None => "private, max-age=0".to_owned(),
        }
    }

    /// Dispatch one `pluginMarket` method.
    ///
    /// # Errors
    ///
    /// The oracle's `plugin-market/*` Remote failures, `gateway/*` argument
    /// failures, or the not-mounted diagnostic.
    pub async fn call(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(market) = &self.market else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        match endpoint {
            "pluginMarket/listIndexes" => serde_json::to_value(market.list_indexes())
                .map_err(|error| RpcFailure::new("gateway/internal", error.to_string(), json!({}))),
            "pluginMarket/search" => {
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "url must be a string"))?;
                let query_value = args
                    .get("query")
                    .ok_or_else(|| argument_refusal(endpoint, "query is required"))?;
                let refresh = query_value
                    .get("refresh")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let fetched_at = query_value.get("fetchedAt").and_then(Value::as_u64);
                let query: MarketQuery = serde_json::from_value(query_value.clone())
                    .map_err(|error| argument_refusal(endpoint, &error.to_string()))?;
                let result = market
                    .search(url, &query, refresh, fetched_at)
                    .await
                    .map_err(market_failure)?;
                serde_json::to_value(result).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            "pluginMarket/readEntryDetail" => {
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "url must be a string"))?;
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "name must be a string"))?;
                let version = args
                    .get("version")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "version must be a string"))?;
                let language = args
                    .get("language")
                    .and_then(Value::as_str)
                    .ok_or_else(|| argument_refusal(endpoint, "language must be a string"))?;
                let options = match args.get("options") {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(options)) => Some(options),
                    Some(_) => {
                        return Err(argument_refusal(endpoint, "options must be an object"));
                    }
                };
                let refresh = match options.and_then(|options| options.get("refresh")) {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(refresh)) => *refresh,
                    Some(_) => {
                        return Err(argument_refusal(
                            endpoint,
                            "options.refresh must be a boolean",
                        ));
                    }
                };
                let preferred = match options.and_then(|options| options.get("npmFileSources")) {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(values)) => values
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .and_then(NpmFileSource::from_name)
                                .ok_or_else(|| {
                                    argument_refusal(
                                        endpoint,
                                        "options.npmFileSources must name jsdelivr, unpkg, or npmmirror",
                                    )
                                })
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    Some(_) => {
                        return Err(argument_refusal(
                            endpoint,
                            "options.npmFileSources must be an array",
                        ));
                    }
                };
                let result = market
                    .read_entry_detail(url, name, version, language, refresh, &preferred)
                    .await
                    .map_err(market_failure)?;
                serde_json::to_value(result).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            "pluginMarket/setIndexes" => {
                let values = args
                    .get("urls")
                    .and_then(Value::as_array)
                    .ok_or_else(|| argument_refusal(endpoint, "urls must be an array"))?;
                let urls = values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            argument_refusal(endpoint, "urls must contain only strings")
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let normalized = market.normalize_indexes(&urls).map_err(|error| {
                    RpcFailure::new(error.code(), error.message(), error.details().clone())
                })?;
                let Some(settings) = &self.settings else {
                    return Err(RpcFailure::new(
                        "plugin-market/settings-unavailable",
                        "Index sources require the settings service and a profile entry",
                        json!({}),
                    ));
                };
                settings.view.write(
                    &settings.ns,
                    &SettingsWrite::Update(json!({ "indexes": normalized })),
                    None,
                )?;
                market.set_indexes(normalized);
                Ok(Value::Null)
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }
}

fn argument_refusal(endpoint: &str, message: &str) -> RpcFailure {
    RpcFailure::gateway("gateway/arguments-invalid", endpoint, message)
}

fn market_failure(error: MarketError) -> RpcFailure {
    match error {
        MarketError::Remote(remote) => {
            RpcFailure::new(remote.code(), remote.message(), remote.details().clone())
        }
        MarketError::Preflight(error) => {
            RpcFailure::new("gateway/internal", error.to_string(), json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_view::SettingsView;
    use async_trait::async_trait;
    use dsh_plugin_market::{
        InstalledBundle, MarketConfig, MarketFetcher, PluginMarket, StaticProfile,
    };
    use dsh_settings::{NamespaceSpec, Schema, SettingsStore, SettingsStoreConfig};
    use serde_json::{Map, Value, json};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    pub(super) const URL: &str = "https://market.example/index.json";

    struct BodyFetcher(Vec<u8>);

    #[async_trait]
    impl MarketFetcher for BodyFetcher {
        async fn fetch(
            &self,
            _url: &str,
            _timeout_ms: u64,
            _max_bytes: usize,
            _cancellation: Option<&CancellationToken>,
        ) -> Result<Vec<u8>, String> {
            Ok(self.0.clone())
        }
    }

    fn body() -> Vec<u8> {
        json!({
            "format": 1,
            "title": "Market",
            "plugins": [
                {"name": "dsh-a", "versions": [{"version": "1.0.0", "publishTimestamp": 10, "source": {"type": "npm"}}]},
                {"name": "dsh-b", "versions": [{"version": "2.0.0", "publishTimestamp": 20, "source": {"type": "npm"}}]},
            ],
        })
        .to_string()
        .into_bytes()
    }

    pub(super) fn api() -> MarketApi {
        let market = PluginMarket::new(
            MarketConfig::default().with_indexes([URL]),
            Arc::new(BodyFetcher(body())),
            Arc::new(StaticProfile {
                bundles: vec![InstalledBundle {
                    name: "dsh-a".to_owned(),
                    version: Some("0.9.0".to_owned()),
                    installed: true,
                    ..InstalledBundle::default()
                }],
                runtime_version: "0.2.3".to_owned(),
                ..StaticProfile::default()
            }),
        );
        MarketApi::with_market(Arc::new(market))
    }

    fn search_args(limit: u64) -> Map<String, Value> {
        json!({
            "url": URL,
            "query": {"sort": {"kind": "index"}, "offset": 0, "limit": limit},
        })
        .as_object()
        .expect("object")
        .clone()
    }

    #[tokio::test]
    async fn an_unmounted_market_refuses_both_reads() {
        let api = MarketApi::unavailable();
        for endpoint in ["pluginMarket/listIndexes", "pluginMarket/search"] {
            let error = api
                .call(endpoint, &Map::new())
                .await
                .expect_err("unmounted");
            assert_eq!(error.code, "gateway/invocation-unavailable");
        }
    }

    #[tokio::test]
    async fn list_indexes_reports_configured_sources_and_their_titles() {
        let api = api();
        let empty = Map::new();
        let before = api
            .call("pluginMarket/listIndexes", &empty)
            .await
            .expect("list");
        assert_eq!(before[0]["url"], json!(URL));
        assert_eq!(before[0]["title"], Value::Null);

        api.call("pluginMarket/search", &search_args(10))
            .await
            .expect("search");
        let after = api
            .call("pluginMarket/listIndexes", &empty)
            .await
            .expect("list");
        assert_eq!(after[0]["title"], json!("Market"));
        assert!(after[0].get("error").is_none());
    }

    #[tokio::test]
    async fn search_returns_annotated_entries_and_the_page_total() {
        let api = api();
        let result = api
            .call("pluginMarket/search", &search_args(1))
            .await
            .expect("search");
        assert_eq!(result["total"], json!(2));
        assert_eq!(result["nextOffset"], json!(1));
        assert_eq!(result["entries"].as_array().expect("entries").len(), 1);
        assert_eq!(result["entries"][0]["name"], json!("dsh-a"));
        assert_eq!(
            result["entries"][0]["installation"]["status"],
            json!("update-available")
        );
        assert_eq!(result["entries"][0]["defaultVersion"], json!("1.0.0"));
        assert_eq!(
            result["entries"][0]["versions"][0]["install"]["spec"],
            json!("dsh-a@1.0.0")
        );
        assert!(result["fetchedAt"].as_u64().is_some());
    }

    #[tokio::test]
    async fn set_indexes_reports_the_missing_settings_entry() {
        let api = api();
        let args = json!({"urls": [URL]}).as_object().expect("object").clone();
        let error = api
            .call("pluginMarket/setIndexes", &args)
            .await
            .expect_err("settings");
        assert_eq!(error.code, "plugin-market/settings-unavailable");
        assert_eq!(
            error.message,
            "Index sources require the settings service and a profile entry"
        );
    }

    fn market_settings(home: &std::path::Path) -> SettingsView {
        let schema = Schema::object([(
            "indexes",
            Schema::array(Schema::string())
                .default(json!([]))
                .volatile(),
        )])
        .volatile();
        let config = SettingsStoreConfig::new(home, "test")
            .with_namespace(NamespaceSpec::new("plugin-entry", schema));
        SettingsView::with_store(Arc::new(std::sync::Mutex::new(
            SettingsStore::open(config).expect("store"),
        )))
    }

    #[tokio::test]
    async fn set_indexes_normalizes_persists_and_updates_the_market() {
        let home = tempfile::tempdir().expect("home");
        let settings = market_settings(home.path());
        let market = Arc::new(PluginMarket::new(
            MarketConfig::default().with_indexes([URL]),
            Arc::new(BodyFetcher(body())),
            Arc::new(StaticProfile::default()),
        ));
        let api =
            MarketApi::with_market(Arc::clone(&market)).with_settings(settings, "plugin-entry");
        let added = "https://other.example/index.json";
        let args = json!({ "urls": [URL, added] })
            .as_object()
            .expect("object")
            .clone();
        assert_eq!(
            api.call("pluginMarket/setIndexes", &args)
                .await
                .expect("set"),
            Value::Null
        );
        assert_eq!(market.indexes(), vec![URL.to_owned(), added.to_owned()]);
        let listed = api
            .call("pluginMarket/listIndexes", &Map::new())
            .await
            .expect("list");
        assert_eq!(listed.as_array().expect("sources").len(), 2);

        let duplicate = json!({ "urls": [URL, URL] })
            .as_object()
            .expect("object")
            .clone();
        let error = api
            .call("pluginMarket/setIndexes", &duplicate)
            .await
            .expect_err("duplicate");
        assert_eq!(error.code, "plugin-market/invalid-index-url");
        assert_eq!(error.details["reason"], json!("duplicate"));

        let malformed = json!({ "urls": [1] }).as_object().expect("object").clone();
        let error = api
            .call("pluginMarket/setIndexes", &malformed)
            .await
            .expect_err("malformed");
        assert_eq!(error.code, "gateway/arguments-invalid");
    }

    #[tokio::test]
    async fn market_failures_keep_their_remote_codes() {
        let api = api();
        let args = json!({
            "url": "https://other.example/index.json",
            "query": {"sort": {"kind": "index"}, "offset": 0, "limit": 10},
        })
        .as_object()
        .expect("object")
        .clone();
        let error = api
            .call("pluginMarket/search", &args)
            .await
            .expect_err("unknown");
        assert_eq!(error.code, "plugin-market/unknown-index");
    }

    #[tokio::test]
    async fn a_malformed_query_is_an_argument_refusal() {
        let api = api();
        let args = json!({
            "url": URL,
            "query": {"sort": {"kind": "index"}, "offset": "zero", "limit": 10},
        })
        .as_object()
        .expect("object")
        .clone();
        let error = api
            .call("pluginMarket/search", &args)
            .await
            .expect_err("invalid");
        assert_eq!(error.code, "gateway/arguments-invalid");
    }
}

#[cfg(test)]
mod detail_tests {
    use super::tests::{URL, api};
    use super::*;

    #[tokio::test]
    async fn refuses_unmounted_unknown_and_malformed_detail_reads() {
        let api = api();
        let detail = json!({"url": URL, "name": "dsh-a", "version": "1.0.0", "language": "en"})
            .as_object()
            .expect("object")
            .clone();
        let error = api
            .call("pluginMarket/readEntryDetail", &detail)
            .await
            .expect_err("unmounted");
        assert_eq!(error.code, "plugin-market/detail-unavailable");

        let unknown = json!({"url": URL, "name": "missing", "version": "1.0.0", "language": "en"})
            .as_object()
            .expect("object")
            .clone();
        let error = api
            .call("pluginMarket/readEntryDetail", &unknown)
            .await
            .expect_err("unknown");
        assert_eq!(error.code, "plugin-market/unknown-plugin");

        let malformed = json!({
            "url": URL, "name": "dsh-a", "version": "1.0.0", "language": "en",
            "options": {"refresh": "yes"},
        })
        .as_object()
        .expect("object")
        .clone();
        let error = api
            .call("pluginMarket/readEntryDetail", &malformed)
            .await
            .expect_err("refresh");
        assert_eq!(error.code, "gateway/arguments-invalid");

        let bad_language =
            json!({"url": URL, "name": "dsh-a", "version": "1.0.0", "language": "../en"})
                .as_object()
                .expect("object")
                .clone();
        let error = api
            .call("pluginMarket/readEntryDetail", &bad_language)
            .await
            .expect_err("language");
        assert_eq!(error.code, "plugin-market/invalid-query");
    }
}
