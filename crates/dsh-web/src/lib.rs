//! `web_fetch`, `web_search`, and the loopback web host.

#![forbid(unsafe_code)]

mod server;

pub use server::{WebAuth, WebServerConfig, WebServerHandle, start_server};

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::time::Duration;

/// Fetch limits.
#[derive(Clone, Copy, Debug)]
pub struct FetchConfig {
    /// Maximum characters returned.
    pub max_chars: usize,
    /// Request timeout.
    pub timeout_ms: u64,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            max_chars: 200_000,
            timeout_ms: 30_000,
        }
    }
}

/// The `web_fetch` tool.
pub struct WebFetchTool {
    config: FetchConfig,
    client: reqwest::Client,
}

impl WebFetchTool {
    /// Build the tool.
    #[must_use]
    pub fn new(config: FetchConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(config.timeout_ms))
            .user_agent("deepseek-harness-rust/0.1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }
}

#[async_trait::async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }

    fn description(&self) -> &str {
        "Fetch the content of a specific HTTP(S) URL and return it decoded to text."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "url",
                json!({"type": "string", "description": "HTTP(S) URL to fetch."}),
            )],
            &["url"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("url", json!({"type": "string"})),
                ("status", json!({"type": "number"})),
                ("content", json!({"type": "string"})),
            ],
            &["url", "status", "content"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let url = arguments
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "url must be a string"))?;
        let parsed = reqwest::Url::parse(url)
            .map_err(|error| ToolError::new("INVALID_URL", format!("invalid URL: {error}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ToolError::new(
                "INVALID_URL",
                "only http and https URLs are supported",
            ));
        }
        let response = self.client.get(parsed).send().await.map_err(|error| {
            ToolError::new("WEB_FETCH_FAILED", format!("request failed: {error}"))
        })?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(|error| {
            ToolError::new("WEB_FETCH_FAILED", format!("cannot read response: {error}"))
        })?;
        let truncated = text.chars().count() > self.config.max_chars;
        let content: String = if truncated {
            text.chars().take(self.config.max_chars).collect()
        } else {
            text
        };
        let body = if truncated {
            format!(
                "{content}\n\n[truncated to {} chars]",
                self.config.max_chars
            )
        } else {
            content.clone()
        };
        Ok(ToolOutput::new(
            json!({"url": url, "status": status, "content": content}),
            vec![json!({"type": "text", "text": body})],
        ))
    }
}

/// One search result.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SearchResult {
    /// Result title.
    pub title: String,
    /// Result URL.
    pub url: String,
    /// Result snippet.
    pub snippet: String,
}

/// A web search provider.
#[async_trait::async_trait]
pub trait WebSearchProvider: Send + Sync {
    /// Run one query.
    async fn search(&self, query: &str) -> Result<Vec<SearchResult>, ToolError>;
}

/// The `web_search` tool.
pub struct WebSearchTool {
    provider: Option<Box<dyn WebSearchProvider>>,
}

impl WebSearchTool {
    /// Build the tool with an optional provider.
    #[must_use]
    pub fn new(provider: Option<Box<dyn WebSearchProvider>>) -> Self {
        Self { provider }
    }
}

#[async_trait::async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web for current information."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "queries",
                json!({"type": "array", "items": {"type": "string"}, "description": "1-10 search queries."}),
            )],
            &["queries"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[(
                "results",
                json!({"type": "array", "items": object_schema(&[
                    ("title", json!({"type": "string"})),
                    ("url", json!({"type": "string"})),
                    ("snippet", json!({"type": "string"})),
                ], &["title", "url", "snippet"])}),
            )],
            &["results"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let Some(provider) = &self.provider else {
            return Err(ToolError::new(
                "WEB_SEARCH_NOT_CONFIGURED",
                "web search requires a configured search provider",
            ));
        };
        let queries = arguments
            .get("queries")
            .and_then(Value::as_array)
            .filter(|queries| !queries.is_empty() && queries.len() <= 10)
            .ok_or_else(|| {
                ToolError::new("INVALID_ARGUMENTS", "queries must contain 1-10 strings")
            })?;
        let mut results = Vec::new();
        for query in queries {
            let query = query
                .as_str()
                .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "queries must be strings"))?;
            results.extend(provider.search(query).await?);
        }
        let text = results
            .iter()
            .map(|result| format!("{} - {}\n{}", result.title, result.url, result.snippet))
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(ToolOutput::new(
            json!({"results": results}),
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

/// Register the web tools.
pub fn register_tools(
    registry: &mut dsh_tools::ToolRegistry,
    config: FetchConfig,
    search: Option<Box<dyn WebSearchProvider>>,
) -> Result<(), String> {
    registry.register(std::sync::Arc::new(WebFetchTool::new(config)))?;
    registry.register(std::sync::Arc::new(WebSearchTool::new(search)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_non_http_urls() {
        let tool = WebFetchTool::new(FetchConfig::default());
        let error = tool
            .execute(
                &json!({"url": "file:///etc/passwd"}),
                &ToolContext::new("call", "/tmp"),
            )
            .await
            .expect_err("denied");
        assert_eq!(error.code, "INVALID_URL");
    }

    #[tokio::test]
    async fn search_without_provider_is_explicit() {
        let tool = WebSearchTool::new(None);
        let error = tool
            .execute(
                &json!({"queries": ["rust"]}),
                &ToolContext::new("call", "/tmp"),
            )
            .await
            .expect_err("missing");
        assert_eq!(error.code, "WEB_SEARCH_NOT_CONFIGURED");
    }
}
