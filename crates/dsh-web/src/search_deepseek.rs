//! DeepSeek search through an Anthropic-compatible Messages model call with the
//! native `web_search_20250305` server tool.
//!
//! Port of the pinned oracle `@deepseek-ai/dsh-web-search-deepseek`. Each search
//! costs a model turn but returns structured result blocks; absence of those
//! blocks is an error rather than a prose-scraping fallback. HTTP redirects are
//! rejected before any credential or request data can reach another origin.

use crate::web::{WebError, WebSearchProvider, WebSearchRequest, WebSearchResult, WebSearchSource};
use async_trait::async_trait;
use reqwest::Url;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;

/// Stable id this provider registers under.
pub const DEEPSEEK_PROVIDER_ID: &str = "deepseek-official";

/// Default auxiliary-search endpoint, including `/v1`; `/messages` is appended.
pub const DEEPSEEK_DEFAULT_BASE_URL: &str = "https://api.deepseek.com/anthropic/v1";

/// Default Anthropic-format model name.
pub const DEEPSEEK_DEFAULT_MODEL: &str = "deepseek-v4-flash";

/// Default `anthropic-version` header value.
pub const DEEPSEEK_DEFAULT_API_VERSION: &str = "2023-06-01";

/// Default upper bound on generated tokens for the Messages request.
pub const DEEPSEEK_DEFAULT_MAX_TOKENS: u64 = 4096;

/// Default maximum `web_search` server-tool uses per request.
pub const DEEPSEEK_DEFAULT_MAX_USES: u64 = 5;

/// Attribution header sent on every request.
const USER_AGENT_VALUE: &str = "deepseek-harness/0.0.1";

/// Environment variable naming the auxiliary-search endpoint.
pub const SEARCH_BASE_URL_ENV: &str = "DEEPSEEK_SEARCH_BASE_URL";

/// Default credential reference named by missing-credential diagnostics.
pub const DEFAULT_API_KEY_ENV: &str = "DEEPSEEK_API_KEY";

/// Picker description: what this provider suits and what it costs or cannot do.
pub const SEARCH_PROVIDER_DESCRIPTION: &str = "No per-search charge, but every search uses extra \
     model tokens. Requires a DeepSeek account or API key.";

/// Resolved provider configuration.
#[derive(Clone, Debug)]
pub struct DeepSeekSearchConfig {
    /// Literal DeepSeek API key; a non-empty value wins over the environment.
    pub api_key: Option<String>,
    /// Credential reference read from the launching environment.
    pub api_key_env: String,
    /// Endpoint base; `/messages` is appended. `None` reads
    /// `DEEPSEEK_SEARCH_BASE_URL`, then the default.
    pub base_url: Option<String>,
    /// Anthropic-format model name.
    pub model: String,
    /// `anthropic-version` header value.
    pub api_version: String,
    /// Upper bound on generated tokens for the Messages request.
    pub max_tokens: u64,
    /// Maximum `web_search` server-tool uses per request.
    pub max_uses: u64,
}

impl Default for DeepSeekSearchConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            api_key_env: DEFAULT_API_KEY_ENV.to_owned(),
            base_url: None,
            model: DEEPSEEK_DEFAULT_MODEL.to_owned(),
            api_version: DEEPSEEK_DEFAULT_API_VERSION.to_owned(),
            max_tokens: DEEPSEEK_DEFAULT_MAX_TOKENS,
            max_uses: DEEPSEEK_DEFAULT_MAX_USES,
        }
    }
}

impl DeepSeekSearchConfig {
    /// Read a configuration whose endpoint comes from the launch environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::default()
    }

    /// The endpoint base this snapshot dispatches to.
    #[must_use]
    pub fn resolved_base_url(&self) -> String {
        self.base_url
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                std::env::var(SEARCH_BASE_URL_ENV)
                    .ok()
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_else(|| DEEPSEEK_DEFAULT_BASE_URL.to_owned())
    }

    /// The literal or environment credential this snapshot sends, when any.
    #[must_use]
    pub fn resolved_api_key(&self) -> Option<String> {
        self.api_key
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                std::env::var(&self.api_key_env)
                    .ok()
                    .filter(|value| !value.is_empty())
            })
    }
}

/// The DeepSeek-backed search provider.
pub struct DeepSeekSearchProvider {
    config: DeepSeekSearchConfig,
    client: reqwest::Client,
}

impl DeepSeekSearchProvider {
    /// Build the provider over one resolved configuration snapshot.
    #[must_use]
    pub fn new(config: DeepSeekSearchConfig) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    /// The configuration this provider was built with.
    #[must_use]
    pub fn config(&self) -> &DeepSeekSearchConfig {
        &self.config
    }

    async fn dispatch(
        &self,
        request: &WebSearchRequest,
        signal: &CancellationToken,
    ) -> Result<WebSearchResult, WebError> {
        if signal.is_cancelled() {
            return Err(search_aborted());
        }
        let base_url = self.config.resolved_base_url();
        let endpoint = format!("{base_url}/messages");
        let api_key = self
            .config
            .resolved_api_key()
            .ok_or_else(|| missing_credential(&self.config.api_key_env))?;
        let body = MessagesRequest {
            model: &self.config.model,
            max_tokens: self.config.max_tokens,
            messages: vec![WireMessage {
                role: "user",
                content: vec![WireContent {
                    kind: "text",
                    text: format!("Perform a web search for the query: {}", request.query),
                }],
            }],
            tools: vec![WireTool {
                kind: "web_search_20250305",
                name: "web_search",
                max_uses: self.config.max_uses,
            }],
            thinking: WireThinking { kind: "disabled" },
        };
        let body = serde_json::to_vec(&body).map_err(|error| {
            endpoint_error(
                &endpoint,
                format!("DeepSeek search request failed: {error}"),
            )
        })?;

        let send = self
            .client
            .post(&endpoint)
            .header("x-api-key", &api_key)
            .header(AUTHORIZATION, format!("Bearer {api_key}"))
            .header("anthropic-version", &self.config.api_version)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, USER_AGENT_VALUE)
            .body(body)
            .send();
        tokio::pin!(send);
        let response = tokio::select! {
            () = signal.cancelled() => return Err(search_aborted()),
            outcome = send => outcome.map_err(|error| {
                endpoint_error(
                    &endpoint,
                    format!("DeepSeek search request failed: {error}"),
                )
            })?,
        };

        let status = response.status();
        if status.is_redirection() {
            return Err(endpoint_error(
                &endpoint,
                "DeepSeek search request failed: redirect responses are not followed".to_owned(),
            ));
        }
        if !status.is_success() {
            let text = read_body(response, signal)
                .await
                .map_err(|error| wrap_read_failure(&endpoint, error))?;
            let mut message = format!("DeepSeek API error (HTTP {})", status.as_u16());
            if let Some(detail) = error_detail(&text) {
                message.push_str(&format!(": {detail}"));
            }
            return Err(endpoint_error(&endpoint, message));
        }

        let text = read_body(response, signal)
            .await
            .map_err(|error| wrap_read_failure(&endpoint, error))?;
        let payload: Value = serde_json::from_str(&text).map_err(|error| {
            endpoint_error(
                &endpoint,
                format!("DeepSeek returned an unprocessable response body: {error}"),
            )
        })?;
        map_anthropic_response(&payload).map_err(|error| endpoint_error(&endpoint, error.message))
    }
}

#[async_trait]
impl WebSearchProvider for DeepSeekSearchProvider {
    fn id(&self) -> &str {
        DEEPSEEK_PROVIDER_ID
    }

    fn description(&self) -> Option<&str> {
        Some(SEARCH_PROVIDER_DESCRIPTION)
    }

    fn available(&self) -> bool {
        self.config.resolved_api_key().is_some()
            && dispatchable(&self.config.resolved_base_url())
            && self.config.max_tokens > 0
            && self.config.max_uses > 0
    }

    async fn ready(&self, _llm_provider: Option<&str>) -> bool {
        self.available()
    }

    async fn search(
        &self,
        request: &WebSearchRequest,
        signal: &CancellationToken,
    ) -> Result<WebSearchResult, WebError> {
        self.dispatch(request, signal).await
    }
}

/// Add endpoint guidance to a body-read failure, leaving cancellation as itself.
fn wrap_read_failure(endpoint: &str, error: WebError) -> WebError {
    if error.code == "WEB_ABORTED" {
        return error;
    }
    endpoint_error(endpoint, error.message)
}

/// Read the response body under the search's cancellation signal.
async fn read_body(
    response: reqwest::Response,
    signal: &CancellationToken,
) -> Result<String, WebError> {
    let read = response.text();
    tokio::pin!(read);
    tokio::select! {
        () = signal.cancelled() => Err(search_aborted()),
        outcome = read => outcome.map_err(|error| {
            // A body read that fails after a redirect-free request is a provider
            // failure; the surrounding operation names the endpoint.
            WebError::new(
                "WEB_PROVIDER_ERROR",
                format!("DeepSeek returned an unprocessable response body: {error}"),
            )
        }),
    }
}

/// Build a `url → cited_text` map from every `text` block's `citations[]`.
#[must_use]
pub fn citation_snippets(blocks: &[Value]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let Some(citations) = block.get("citations").and_then(Value::as_array) else {
            continue;
        };
        for citation in citations {
            let url = citation.get("url").and_then(Value::as_str).unwrap_or("");
            let cited = citation
                .get("cited_text")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !url.is_empty() && !cited.is_empty() {
                map.entry(url.to_owned())
                    .or_insert_with(|| cited.to_owned());
            }
        }
    }
    map
}

/// Map a DeepSeek Anthropic Messages response to a normalized search result.
pub fn map_anthropic_response(response: &Value) -> Result<WebSearchResult, WebError> {
    let blocks = response
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let result_blocks: Vec<&Value> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("web_search_tool_result"))
        .collect();
    if result_blocks.is_empty() {
        return Err(WebError::new(
            "WEB_PROVIDER_ERROR",
            "DeepSeek returned no web_search_tool_result blocks; the request may not have triggered native web search",
        ));
    }

    let snippets = citation_snippets(blocks);
    let mut seen = std::collections::HashSet::new();
    let mut sources = Vec::new();
    for block in result_blocks {
        let Some(items) = block.get("content").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("web_search_result") {
                continue;
            }
            let url = item.get("url").and_then(Value::as_str).unwrap_or("");
            if url.is_empty() || !seen.insert(url.to_owned()) {
                continue;
            }
            let own_snippet = item
                .get("snippet")
                .and_then(Value::as_str)
                .filter(|snippet| !snippet.is_empty());
            let snippet = own_snippet
                .map(str::to_owned)
                .or_else(|| snippets.get(url).cloned());
            sources.push(WebSearchSource {
                url: url.to_owned(),
                title: non_empty_string(item, "title"),
                snippet,
                summary: None,
                published_at: non_empty_string(item, "page_age"),
            });
        }
    }
    Ok(WebSearchResult {
        content: None,
        sources,
        truncated: false,
    })
}

fn non_empty_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Extract the provider's error detail from a best-effort error envelope.
fn error_detail(text: &str) -> Option<String> {
    let payload: Value = serde_json::from_str(text).ok()?;
    let detail = match payload.get("error") {
        Some(Value::String(detail)) => Some(detail.clone()),
        Some(Value::Object(error)) => error
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => payload
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }?;
    if detail.is_empty() {
        None
    } else {
        Some(detail)
    }
}

/// Add endpoint recovery instructions to failures after request dispatch begins.
fn endpoint_error(endpoint: &str, message: String) -> WebError {
    WebError::new(
        "WEB_PROVIDER_ERROR",
        format!(
            "{message}\n\nThe web request used endpoint {endpoint:?}. Search endpoint configuration \
             is separate from chat. If that endpoint is not intended, guide the user to Plugins > \
             Built-in plugin settings > Web search and fetch, select DeepSeek server-side search \
             under Search, and change and save its Base URL. If that settings page is unavailable, \
             the user can set web-search-deepseek.baseURL to a trusted DeepSeek endpoint. Only the \
             user should choose or change the endpoint."
        ),
    )
}

fn missing_credential(reference: &str) -> WebError {
    WebError::new(
        "WEB_PROVIDER_CREDENTIAL_MISSING",
        format!(
            "DeepSeek search has no API key for \"{reference}\"; store it through the credentials \
             service (the web Models page writes it), export it in the launching environment, or \
             set a literal \"apiKey\" in the web-search-deepseek config; a conversation using a \
             DeepSeek Account model searches with the account sign-in instead"
        ),
    )
}

fn search_aborted() -> WebError {
    WebError::new("WEB_ABORTED", "DeepSeek search aborted")
}

/// True for a base URL a search can be sent to: it parses and embeds no
/// credentials.
fn dispatchable(base_url: &str) -> bool {
    let Ok(url) = Url::parse(base_url) else {
        return false;
    };
    url.username().is_empty() && url.password().is_none_or(str::is_empty)
}

#[derive(Serialize)]
struct MessagesRequest<'a> {
    model: &'a str,
    max_tokens: u64,
    messages: Vec<WireMessage<'a>>,
    tools: Vec<WireTool>,
    thinking: WireThinking,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'a str,
    content: Vec<WireContent<'a>>,
}

#[derive(Serialize)]
struct WireContent<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    text: String,
}

#[derive(Serialize)]
struct WireTool {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'static str,
    max_uses: u64,
}

#[derive(Serialize)]
struct WireThinking {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn response() -> Value {
        json!({
            "content": [
                {
                    "type": "text",
                    "text": "Here is what I found.",
                    "citations": [
                        {"type": "web_search_result_location", "url": "https://a.test", "cited_text": "excerpt for A"}
                    ]
                },
                {
                    "type": "web_search_tool_result",
                    "content": [
                        {"type": "web_search_result", "url": "https://a.test", "title": "A", "page_age": "2026-02-02"},
                        {"type": "web_search_result", "url": "https://b.test", "title": "B"}
                    ]
                }
            ]
        })
    }

    #[test]
    fn maps_results_and_citation_snippets() {
        let result = map_anthropic_response(&response()).expect("mapped");
        assert_eq!(
            result.sources,
            vec![
                WebSearchSource {
                    url: "https://a.test".to_owned(),
                    title: Some("A".to_owned()),
                    snippet: Some("excerpt for A".to_owned()),
                    summary: None,
                    published_at: Some("2026-02-02".to_owned()),
                },
                WebSearchSource {
                    url: "https://b.test".to_owned(),
                    title: Some("B".to_owned()),
                    snippet: None,
                    summary: None,
                    published_at: None,
                },
            ]
        );
        assert!(!result.truncated);
    }

    #[test]
    fn item_snippet_wins_and_empty_optional_fields_are_omitted() {
        let payload = json!({
            "content": [
                {"type": "text", "citations": [
                    {"url": "https://own.test", "cited_text": "answer text"},
                    {"url": "https://empty.test", "cited_text": "excerpt for empty"},
                ]},
                {"type": "web_search_tool_result", "content": [
                    {"type": "web_search_result", "url": "https://own.test", "snippet": "page excerpt"},
                    {"type": "web_search_result", "url": "https://empty.test", "snippet": ""},
                    {"type": "web_search_result", "url": "https://blank.test", "title": "", "page_age": ""},
                ]}
            ]
        });
        let result = map_anthropic_response(&payload).expect("mapped");
        assert_eq!(
            result.sources,
            vec![
                WebSearchSource {
                    url: "https://own.test".to_owned(),
                    snippet: Some("page excerpt".to_owned()),
                    ..WebSearchSource::default()
                },
                WebSearchSource {
                    url: "https://empty.test".to_owned(),
                    snippet: Some("excerpt for empty".to_owned()),
                    ..WebSearchSource::default()
                },
                WebSearchSource {
                    url: "https://blank.test".to_owned(),
                    ..WebSearchSource::default()
                },
            ]
        );
    }

    #[test]
    fn dedupes_and_skips_unusable_items() {
        let payload = json!({
            "content": [
                {"type": "web_search_tool_result", "content": [
                    {"type": "web_search_result", "url": "https://a.test", "title": "first"},
                    {"type": "web_search_result_error", "url": "https://err.test"},
                    {"type": "web_search_result", "url": ""}
                ]},
                {"type": "web_search_tool_result", "content": [
                    {"type": "web_search_result", "url": "https://a.test", "title": "second"}
                ]},
                {"type": "web_search_tool_result"}
            ]
        });
        let result = map_anthropic_response(&payload).expect("mapped");
        assert_eq!(result.sources.len(), 1);
        assert_eq!(result.sources[0].title.as_deref(), Some("first"));
    }

    #[test]
    fn rejects_a_response_without_result_blocks() {
        let payload = json!({"content": [{"type": "text", "text": "just prose"}]});
        let error = map_anthropic_response(&payload).expect_err("strict");
        assert_eq!(error.code, "WEB_PROVIDER_ERROR");
        assert_eq!(
            error.message,
            "DeepSeek returned no web_search_tool_result blocks; the request may not have triggered native web search"
        );
        assert_eq!(
            map_anthropic_response(&json!({})).expect_err("absent").code,
            "WEB_PROVIDER_ERROR"
        );
    }

    #[test]
    fn availability_requires_key_limits_and_dispatchable_base() {
        let available = DeepSeekSearchProvider::new(DeepSeekSearchConfig {
            api_key: Some("ds-key".to_owned()),
            base_url: Some("https://api.deepseek.test/anthropic/v1".to_owned()),
            ..DeepSeekSearchConfig::default()
        });
        assert!(available.available());

        let no_key = DeepSeekSearchProvider::new(DeepSeekSearchConfig {
            api_key: Some(String::new()),
            base_url: Some("https://api.deepseek.test/anthropic/v1".to_owned()),
            ..DeepSeekSearchConfig::default()
        });
        assert!(!no_key.available());

        for base_url in ["not a url", "https://user@api.deepseek.test/anthropic/v1"] {
            let provider = DeepSeekSearchProvider::new(DeepSeekSearchConfig {
                api_key: Some("k".to_owned()),
                base_url: Some(base_url.to_owned()),
                ..DeepSeekSearchConfig::default()
            });
            assert!(!provider.available(), "{base_url}");
        }

        let zero_tokens = DeepSeekSearchProvider::new(DeepSeekSearchConfig {
            api_key: Some("k".to_owned()),
            base_url: Some("https://api.deepseek.test/anthropic/v1".to_owned()),
            max_tokens: 0,
            ..DeepSeekSearchConfig::default()
        });
        assert!(!zero_tokens.available());
    }
}
