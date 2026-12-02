//! The web capability seam: request/result types, provider registries, and
//! execution-time provider selection.
//!
//! Port of the pinned oracle `@deepseek-ai/dsh-web`. Search and fetch share one
//! seam so provider selection, cancellation, errors, and product configuration
//! have one owner, while retaining separate request and result types.

use async_trait::async_trait;
use std::fmt;
use std::sync::{Arc, RwLock};
use tokio_util::sync::CancellationToken;

/// A typed web failure with a machine-routable, open-string code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct WebError {
    /// Stable routing code.
    pub code: String,
    /// Human-readable, model-facing message.
    pub message: String,
}

impl WebError {
    /// Build an error with a code and message.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Provider routes of the DeepSeek API-key and account models.
pub const DEEPSEEK_MODEL_ROUTES: [&str; 2] = ["deepseek-official", "deepseek-account"];

/// Search provider preferred on a DeepSeek model route while none is configured.
pub const DEEPSEEK_ROUTE_SEARCH_PROVIDER: &str = "deepseek-official";

/// Search provider preferred on every other route and outside a model request.
pub const OTHER_ROUTE_SEARCH_PROVIDER: &str = "deepseek-search-api";

/// What one search-capable backend is asked to search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSearchRequest {
    /// The one query this request searches.
    pub query: String,
    /// Upper bound on returned sources; the seam truncates to it.
    pub max_results: Option<usize>,
    /// Provider route id of the model request this search serves.
    pub llm_provider: Option<String>,
}

/// One citeable source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebSearchSource {
    /// The source URL; always present.
    pub url: String,
    /// Display title, when the provider returned one.
    pub title: Option<String>,
    /// Short excerpt suited to display.
    pub snippet: Option<String>,
    /// Longer excerpt suited to model reading; consumers bound its length.
    pub summary: Option<String>,
    /// Provider-supplied publication or crawl timestamp.
    pub published_at: Option<String>,
}

/// Normalized search outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebSearchResult {
    /// Optional provider-generated answer text, search context, or summary.
    pub content: Option<String>,
    /// Citeable sources, already truncated to the request's `max_results`.
    pub sources: Vec<WebSearchSource>,
    /// True when the seam dropped sources to honor `max_results`.
    pub truncated: bool,
}

/// What one fetch-capable backend is asked to retrieve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFetchRequest {
    /// The HTTP(S) URL to retrieve.
    pub url: String,
}

/// The decoded body of a fetched resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebFetchBody {
    /// Decoded HTML markup, to be converted for display.
    Html(String),
    /// Decoded text, passed through verbatim.
    Text(String),
}

impl WebFetchBody {
    /// The body kind's wire name.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Html(_) => "html",
            Self::Text(_) => "text",
        }
    }

    /// The decoded content.
    #[must_use]
    pub fn content(&self) -> &str {
        match self {
            Self::Html(content) | Self::Text(content) => content,
        }
    }
}

/// Normalized fetch outcome. A successful network fetch of a non-2xx response
/// is a result, not an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFetchResult {
    /// The final URL after allowed redirects.
    pub url: String,
    /// HTTP status code of the fetched response.
    pub status_code: u16,
    /// Decoded body, classified by content kind.
    pub body: WebFetchBody,
    /// True when the provider capped the decoded body.
    pub truncated: bool,
}

/// A registered provider's picker entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebProviderInfo {
    /// The provider's registry id.
    pub id: String,
    /// The provider's display name, when it declares one.
    pub title: Option<String>,
    /// The provider's picker description, when it declares one.
    pub description: Option<String>,
}

/// Every currently registered search and fetch provider, in registration order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebProviderList {
    /// Registered search providers.
    pub search: Vec<WebProviderInfo>,
    /// Registered fetch providers.
    pub fetch: Vec<WebProviderInfo>,
}

/// A search-capable backend.
#[async_trait]
pub trait WebSearchProvider: Send + Sync {
    /// Stable id this provider registers under, unique among search providers.
    fn id(&self) -> &str;

    /// Display name of this provider.
    fn title(&self) -> Option<&str> {
        None
    }

    /// What this provider is suited for and what it costs or cannot do.
    fn description(&self) -> Option<&str> {
        None
    }

    /// Cheap local usability check; must not make network calls.
    fn available(&self) -> bool;

    /// Whether a search made for `llm_provider` has a credential to send.
    /// Checks configuration only and must not make network calls.
    async fn ready(&self, _llm_provider: Option<&str>) -> bool {
        true
    }

    /// Run one search; honor `signal` for cancellation.
    async fn search(
        &self,
        request: &WebSearchRequest,
        signal: &CancellationToken,
    ) -> Result<WebSearchResult, WebError>;
}

/// A fetch-capable backend.
#[async_trait]
pub trait WebFetchProvider: Send + Sync {
    /// Stable id this provider registers under, unique among fetch providers.
    fn id(&self) -> &str;

    /// Display name of this provider.
    fn title(&self) -> Option<&str> {
        None
    }

    /// What this provider is suited for and what it costs or cannot do.
    fn description(&self) -> Option<&str> {
        None
    }

    /// Cheap local usability check; must not make network calls.
    fn available(&self) -> bool;

    /// Whether a fetch made for `llm_provider` has a credential to send.
    /// Checks configuration only and must not make network calls.
    async fn ready(&self, _llm_provider: Option<&str>) -> bool {
        true
    }

    /// Retrieve one URL; honor `signal` for cancellation.
    async fn fetch(
        &self,
        request: &WebFetchRequest,
        signal: &CancellationToken,
    ) -> Result<WebFetchResult, WebError>;
}

/// The web access service. Registered providers are selected per operation:
/// a configured id wins, otherwise the route-preferred provider, otherwise the
/// single usable provider; several usable providers without a preference are
/// ambiguous and none is unavailable.
pub struct WebRuntime {
    search: RwLock<Vec<Arc<dyn WebSearchProvider>>>,
    fetch: RwLock<Vec<Arc<dyn WebFetchProvider>>>,
    search_provider: Option<String>,
    fetch_provider: Option<String>,
}

impl Default for WebRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for WebRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebRuntime")
            .field("search", &self.search_ids())
            .field("fetch", &self.fetch_ids())
            .finish()
    }
}

impl WebRuntime {
    /// Build the seam with provider selection read from
    /// `DSH_WEB_SEARCH_PROVIDER` and `DSH_WEB_FETCH_PROVIDER`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(
            std::env::var("DSH_WEB_SEARCH_PROVIDER").ok(),
            std::env::var("DSH_WEB_FETCH_PROVIDER").ok(),
        )
    }

    /// Build the seam with explicit provider selections.
    #[must_use]
    pub fn with_config(search_provider: Option<String>, fetch_provider: Option<String>) -> Self {
        Self {
            search: RwLock::new(Vec::new()),
            fetch: RwLock::new(Vec::new()),
            search_provider,
            fetch_provider,
        }
    }

    /// The configured search provider id, including an environment override.
    #[must_use]
    pub fn search_provider_config(&self) -> Option<&str> {
        self.search_provider.as_deref()
    }

    /// The configured fetch provider id, including an environment override.
    #[must_use]
    pub fn fetch_provider_config(&self) -> Option<&str> {
        self.fetch_provider.as_deref()
    }

    /// Register a search provider, rejecting a duplicate id.
    pub fn register_search_provider(
        &self,
        provider: Arc<dyn WebSearchProvider>,
    ) -> Result<(), WebError> {
        let id = provider.id().to_owned();
        let mut providers = self
            .search
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if providers.iter().any(|registered| registered.id() == id) {
            return Err(WebError::new(
                "WEB_DUPLICATE_PROVIDER",
                format!("a web provider with id \"{id}\" is already registered"),
            ));
        }
        providers.push(provider);
        Ok(())
    }

    /// Register a fetch provider, rejecting a duplicate id.
    pub fn register_fetch_provider(
        &self,
        provider: Arc<dyn WebFetchProvider>,
    ) -> Result<(), WebError> {
        let id = provider.id().to_owned();
        let mut providers = self
            .fetch
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if providers.iter().any(|registered| registered.id() == id) {
            return Err(WebError::new(
                "WEB_DUPLICATE_PROVIDER",
                format!("a web provider with id \"{id}\" is already registered"),
            ));
        }
        providers.push(provider);
        Ok(())
    }

    /// Remove a search provider by id, returning whether one was registered.
    pub fn unregister_search_provider(&self, id: &str) -> bool {
        let mut providers = self
            .search
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = providers.len();
        providers.retain(|provider| provider.id() != id);
        providers.len() != before
    }

    /// Remove a fetch provider by id, returning whether one was registered.
    pub fn unregister_fetch_provider(&self, id: &str) -> bool {
        let mut providers = self
            .fetch
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = providers.len();
        providers.retain(|provider| provider.id() != id);
        providers.len() != before
    }

    /// List every registered provider for provider pickers. Availability does
    /// not filter the lists.
    #[must_use]
    pub fn list_providers(&self) -> WebProviderList {
        let search = self
            .search
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fetch = self
            .fetch
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        WebProviderList {
            search: search
                .iter()
                .map(|provider| WebProviderInfo {
                    id: provider.id().to_owned(),
                    title: provider.title().map(str::to_owned),
                    description: provider.description().map(str::to_owned),
                })
                .collect(),
            fetch: fetch
                .iter()
                .map(|provider| WebProviderInfo {
                    id: provider.id().to_owned(),
                    title: provider.title().map(str::to_owned),
                    description: provider.description().map(str::to_owned),
                })
                .collect(),
        }
    }

    /// Run one search through the selected provider, capped to
    /// `request.max_results`.
    pub async fn search(
        &self,
        request: &WebSearchRequest,
        signal: &CancellationToken,
    ) -> Result<WebSearchResult, WebError> {
        let provider = self.select_search(request.llm_provider.as_deref())?;
        let result = provider.search(request, signal).await?;
        Ok(cap_sources(result, request.max_results))
    }

    /// Whether the provider `search()` would select can authenticate a search
    /// made for `llm_provider`. A selection failure answers true because
    /// `search()` reports that failure itself.
    pub async fn search_ready(&self, llm_provider: Option<&str>) -> bool {
        match self.select_search(llm_provider) {
            Ok(provider) => provider.ready(llm_provider).await,
            Err(_selection_failure) => true,
        }
    }

    /// Retrieve one URL through the selected provider.
    pub async fn fetch(
        &self,
        request: &WebFetchRequest,
        signal: &CancellationToken,
    ) -> Result<WebFetchResult, WebError> {
        let provider = self.select_fetch()?;
        provider.fetch(request, signal).await
    }

    /// Whether the provider `fetch()` would select can authenticate a fetch
    /// made for `llm_provider`.
    pub async fn fetch_ready(&self, llm_provider: Option<&str>) -> bool {
        match self.select_fetch() {
            Ok(provider) => provider.ready(llm_provider).await,
            Err(_selection_failure) => true,
        }
    }

    fn search_ids(&self) -> Vec<String> {
        self.search
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|provider| provider.id().to_owned())
            .collect()
    }

    fn fetch_ids(&self) -> Vec<String> {
        self.fetch
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|provider| provider.id().to_owned())
            .collect()
    }

    /// Select the search provider with the documented rules.
    fn select_search(
        &self,
        llm_provider: Option<&str>,
    ) -> Result<Arc<dyn WebSearchProvider>, WebError> {
        let providers = self
            .search
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ids: Vec<&str> = providers.iter().map(|provider| provider.id()).collect();
        let usable: Vec<bool> = providers
            .iter()
            .map(|provider| provider.available())
            .collect();
        let preferred = match llm_provider {
            Some(route) if DEEPSEEK_MODEL_ROUTES.contains(&route) => DEEPSEEK_ROUTE_SEARCH_PROVIDER,
            _ => OTHER_ROUTE_SEARCH_PROVIDER,
        };
        let index = select_provider_index(
            &ids,
            &usable,
            self.search_provider.as_deref(),
            Some(preferred),
        )?;
        Ok(Arc::clone(&providers[index]))
    }

    /// Select the fetch provider with the documented rules.
    fn select_fetch(&self) -> Result<Arc<dyn WebFetchProvider>, WebError> {
        let providers = self
            .fetch
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ids: Vec<&str> = providers.iter().map(|provider| provider.id()).collect();
        let usable: Vec<bool> = providers
            .iter()
            .map(|provider| provider.available())
            .collect();
        let index = select_provider_index(&ids, &usable, self.fetch_provider.as_deref(), None)?;
        Ok(Arc::clone(&providers[index]))
    }
}

/// Resolve one provider index from configured, preferred, and usable inputs.
fn select_provider_index(
    ids: &[&str],
    usable: &[bool],
    configured: Option<&str>,
    preferred: Option<&str>,
) -> Result<usize, WebError> {
    if let Some(configured) = configured {
        let Some(index) = ids.iter().position(|id| *id == configured) else {
            return Err(WebError::new(
                "WEB_PROVIDER_CONFIGURED_MISSING",
                format!("configured web provider \"{configured}\" is not registered"),
            ));
        };
        if !usable[index] {
            return Err(WebError::new(
                "WEB_PROVIDER_CONFIGURED_UNAVAILABLE",
                format!("configured web provider \"{configured}\" is registered but unavailable"),
            ));
        }
        return Ok(index);
    }
    if let Some(preferred) = preferred
        && let Some(index) = ids.iter().position(|id| *id == preferred)
        && usable[index]
    {
        return Ok(index);
    }
    let usable_indexes: Vec<usize> = usable
        .iter()
        .enumerate()
        .filter(|(_, available)| **available)
        .map(|(index, _)| index)
        .collect();
    match usable_indexes.as_slice() {
        [] => Err(WebError::new(
            "WEB_PROVIDER_UNAVAILABLE",
            "no usable web provider is registered",
        )),
        [only] => Ok(*only),
        many => Err(WebError::new(
            "WEB_PROVIDER_AMBIGUOUS",
            format!(
                "multiple usable web providers are registered ({}); configure one explicitly",
                many.iter()
                    .map(|index| ids[*index])
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

/// Enforce `max_results` on a search result: truncate `sources` and flag it.
#[must_use]
pub fn cap_sources(result: WebSearchResult, max_results: Option<usize>) -> WebSearchResult {
    let Some(max_results) = max_results else {
        return result;
    };
    if result.sources.len() <= max_results {
        return result;
    }
    let mut capped = result;
    capped.sources.truncate(max_results);
    capped.truncated = true;
    capped
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Search {
        id: String,
        available: bool,
        result: WebSearchResult,
    }

    #[async_trait]
    impl WebSearchProvider for Search {
        fn id(&self) -> &str {
            &self.id
        }

        fn available(&self) -> bool {
            self.available
        }

        async fn search(
            &self,
            _request: &WebSearchRequest,
            _signal: &CancellationToken,
        ) -> Result<WebSearchResult, WebError> {
            Ok(self.result.clone())
        }
    }

    struct Fetch {
        id: String,
        available: bool,
    }

    #[async_trait]
    impl WebFetchProvider for Fetch {
        fn id(&self) -> &str {
            &self.id
        }

        fn available(&self) -> bool {
            self.available
        }

        async fn fetch(
            &self,
            request: &WebFetchRequest,
            _signal: &CancellationToken,
        ) -> Result<WebFetchResult, WebError> {
            Ok(WebFetchResult {
                url: request.url.clone(),
                status_code: 200,
                body: WebFetchBody::Text("ok".to_owned()),
                truncated: false,
            })
        }
    }

    fn search(id: &str, available: bool, content: &str) -> Arc<dyn WebSearchProvider> {
        Arc::new(Search {
            id: id.to_owned(),
            available,
            result: WebSearchResult {
                content: Some(content.to_owned()),
                ..WebSearchResult::default()
            },
        })
    }

    fn fetch(id: &str, available: bool) -> Arc<dyn WebFetchProvider> {
        Arc::new(Fetch {
            id: id.to_owned(),
            available,
        })
    }

    fn request() -> WebSearchRequest {
        WebSearchRequest {
            query: "q".to_owned(),
            max_results: None,
            llm_provider: None,
        }
    }

    fn empty() -> WebSearchResult {
        WebSearchResult::default()
    }

    #[tokio::test]
    async fn rejects_duplicate_ids() {
        let runtime = WebRuntime::with_config(None, None);
        runtime
            .register_search_provider(search("exa", true, "exa"))
            .expect("register");
        let error = runtime
            .register_search_provider(search("exa", true, "exa"))
            .expect_err("duplicate");
        assert_eq!(error.code, "WEB_DUPLICATE_PROVIDER");
        assert_eq!(
            error.message,
            "a web provider with id \"exa\" is already registered"
        );
    }

    #[tokio::test]
    async fn resolves_configured_and_auto_selection() {
        let runtime = WebRuntime::with_config(None, None);
        let error = runtime
            .search(&request(), &CancellationToken::new())
            .await
            .expect_err("none");
        assert_eq!(error.code, "WEB_PROVIDER_UNAVAILABLE");

        runtime
            .register_search_provider(search("exa", false, "exa"))
            .expect("register");
        let error = runtime
            .search(&request(), &CancellationToken::new())
            .await
            .expect_err("unusable");
        assert_eq!(error.code, "WEB_PROVIDER_UNAVAILABLE");

        runtime
            .register_search_provider(search("usable", true, "usable"))
            .expect("register");
        let result = runtime
            .search(&request(), &CancellationToken::new())
            .await
            .expect("selected");
        assert_eq!(result.content.as_deref(), Some("usable"));

        let configured = WebRuntime::with_config(Some("missing".to_owned()), None);
        configured
            .register_search_provider(search("usable", true, "usable"))
            .expect("register");
        let error = configured
            .search(&request(), &CancellationToken::new())
            .await
            .expect_err("missing");
        assert_eq!(error.code, "WEB_PROVIDER_CONFIGURED_MISSING");
        assert_eq!(
            error.message,
            "configured web provider \"missing\" is not registered"
        );

        let unavailable = WebRuntime::with_config(Some("down".to_owned()), None);
        unavailable
            .register_search_provider(search("down", false, "down"))
            .expect("register");
        let error = unavailable
            .search(&request(), &CancellationToken::new())
            .await
            .expect_err("unavailable");
        assert_eq!(error.code, "WEB_PROVIDER_CONFIGURED_UNAVAILABLE");
        assert_eq!(
            error.message,
            "configured web provider \"down\" is registered but unavailable"
        );
    }

    #[tokio::test]
    async fn reports_ambiguity_and_never_picks_by_order() {
        let runtime = WebRuntime::with_config(None, None);
        runtime
            .register_search_provider(search("b", true, "b"))
            .expect("register");
        runtime
            .register_search_provider(search("a", true, "a"))
            .expect("register");
        let error = runtime
            .search(&request(), &CancellationToken::new())
            .await
            .expect_err("ambiguous");
        assert_eq!(error.code, "WEB_PROVIDER_AMBIGUOUS");
        assert_eq!(
            error.message,
            "multiple usable web providers are registered (b, a); configure one explicitly"
        );
    }

    #[tokio::test]
    async fn prefers_the_route_provider_while_unconfigured() {
        let runtime = WebRuntime::with_config(None, None);
        runtime
            .register_search_provider(search("deepseek-search-api", true, "api"))
            .expect("register");
        runtime
            .register_search_provider(search("deepseek-official", true, "messages"))
            .expect("register");

        for route in ["deepseek-official", "deepseek-account"] {
            let mut request = request();
            request.llm_provider = Some(route.to_owned());
            let result = runtime
                .search(&request, &CancellationToken::new())
                .await
                .expect("preferred");
            assert_eq!(result.content.as_deref(), Some("messages"));
        }
        for route in [Some("openai"), None] {
            let mut request = request();
            request.llm_provider = route.map(str::to_owned);
            let result = runtime
                .search(&request, &CancellationToken::new())
                .await
                .expect("preferred");
            assert_eq!(result.content.as_deref(), Some("api"));
        }

        let runtime = WebRuntime::with_config(None, None);
        runtime
            .register_search_provider(search("deepseek-search-api", true, "api"))
            .expect("register");
        runtime
            .register_search_provider(search("deepseek-official", false, "messages"))
            .expect("register");
        let mut request = request();
        request.llm_provider = Some("deepseek-official".to_owned());
        let result = runtime
            .search(&request, &CancellationToken::new())
            .await
            .expect("fallback");
        assert_eq!(result.content.as_deref(), Some("api"));
    }

    #[tokio::test]
    async fn caps_sources_and_flags_truncation() {
        let runtime = WebRuntime::with_config(None, None);
        let provider = Arc::new(Search {
            id: "p".to_owned(),
            available: true,
            result: WebSearchResult {
                content: None,
                sources: vec![
                    WebSearchSource {
                        url: "https://1".to_owned(),
                        ..WebSearchSource::default()
                    },
                    WebSearchSource {
                        url: "https://2".to_owned(),
                        ..WebSearchSource::default()
                    },
                ],
                truncated: false,
            },
        });
        runtime
            .register_search_provider(provider)
            .expect("register");
        let mut request = request();
        request.max_results = Some(1);
        let result = runtime
            .search(&request, &CancellationToken::new())
            .await
            .expect("search");
        assert_eq!(result.sources.len(), 1);
        assert!(result.truncated);

        let direct = cap_sources(empty(), Some(2));
        assert!(!direct.truncated);
        assert!(direct.sources.is_empty());
    }

    #[tokio::test]
    async fn fetch_uses_its_own_registry() {
        let runtime = WebRuntime::with_config(None, None);
        runtime
            .register_search_provider(search("search", true, "x"))
            .expect("register search");
        let error = runtime
            .fetch(
                &WebFetchRequest {
                    url: "https://example.com".to_owned(),
                },
                &CancellationToken::new(),
            )
            .await
            .expect_err("none");
        assert_eq!(error.code, "WEB_PROVIDER_UNAVAILABLE");

        runtime
            .register_fetch_provider(fetch("http", true))
            .expect("register fetch");
        let result = runtime
            .fetch(
                &WebFetchRequest {
                    url: "https://example.com".to_owned(),
                },
                &CancellationToken::new(),
            )
            .await
            .expect("fetch");
        assert_eq!(result.body.content(), "ok");

        assert!(runtime.unregister_fetch_provider("http"));
        assert!(!runtime.unregister_fetch_provider("http"));
        let error = runtime
            .fetch(
                &WebFetchRequest {
                    url: "https://example.com".to_owned(),
                },
                &CancellationToken::new(),
            )
            .await
            .expect_err("removed");
        assert_eq!(error.code, "WEB_PROVIDER_UNAVAILABLE");
    }

    #[tokio::test]
    async fn readiness_answers_from_the_selected_provider() {
        struct Readiness {
            id: String,
            ready: bool,
            asked: Arc<RwLock<Vec<Option<String>>>>,
        }

        #[async_trait]
        impl WebSearchProvider for Readiness {
            fn id(&self) -> &str {
                &self.id
            }

            fn available(&self) -> bool {
                true
            }

            async fn ready(&self, llm_provider: Option<&str>) -> bool {
                self.asked
                    .write()
                    .expect("asked")
                    .push(llm_provider.map(str::to_owned));
                self.ready
            }

            async fn search(
                &self,
                _request: &WebSearchRequest,
                _signal: &CancellationToken,
            ) -> Result<WebSearchResult, WebError> {
                Ok(WebSearchResult::default())
            }
        }

        let asked = Arc::new(RwLock::new(Vec::new()));
        let runtime = WebRuntime::with_config(Some("configured".to_owned()), None);
        runtime
            .register_search_provider(Arc::new(Readiness {
                id: "configured".to_owned(),
                ready: false,
                asked: Arc::clone(&asked),
            }))
            .expect("register");
        runtime
            .register_search_provider(Arc::new(Readiness {
                id: "other".to_owned(),
                ready: true,
                asked: Arc::clone(&asked),
            }))
            .expect("register");
        assert!(!runtime.search_ready(Some("deepseek-official")).await);
        assert_eq!(
            *asked.read().expect("asked"),
            vec![Some("deepseek-official".to_owned())]
        );

        // A selection failure answers true, leaving search() to report it.
        let missing = WebRuntime::with_config(Some("missing".to_owned()), None);
        assert!(missing.search_ready(None).await);
        let empty = WebRuntime::with_config(None, None);
        assert!(empty.fetch_ready(None).await);
    }

    #[tokio::test]
    async fn lists_selected_providers() {
        let runtime = WebRuntime::with_config(None, None);
        runtime
            .register_search_provider(search("b", true, "b"))
            .expect("register");
        runtime
            .register_fetch_provider(fetch("http", true))
            .expect("register");
        let list = runtime.list_providers();
        assert_eq!(list.search.len(), 1);
        assert_eq!(list.search[0].id, "b");
        assert_eq!(list.fetch[0].id, "http");
    }
}
