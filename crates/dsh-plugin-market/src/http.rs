//! The HTTP(S) index body reader, including redirect refusal and the byte
//! bound.
//!
//! Ports `fetchIndexBody`/`readBody` from
//! `packages/boot/plugin-market/src/index.ts`. A fetcher with a mounted
//! [`GitRepositoryCache`] also reads `git+https`/`git+ssh` index bodies.

use crate::repository_cache::GitRepositoryCache;
use crate::service::MarketFetcher;
use async_trait::async_trait;
use dsh_plugin_detail::DetailFailureReason;
use dsh_plugin_market_index::parse_git_market_index_source;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Reads index bodies over HTTP(S).
#[derive(Clone, Debug)]
pub struct HttpMarketFetcher {
    client: reqwest::Client,
    git: Option<Arc<GitRepositoryCache>>,
}

impl HttpMarketFetcher {
    /// Build a client that refuses redirects.
    ///
    /// # Errors
    ///
    /// The HTTP client could not be constructed.
    pub fn new() -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { client, git: None })
    }

    /// Mount one preconfigured client.
    #[must_use]
    pub fn from_client(client: reqwest::Client) -> Self {
        Self { client, git: None }
    }

    /// Read `git+https`/`git+ssh` index bodies through a mounted clone cache.
    #[must_use]
    pub fn with_git_cache(mut self, cache: Arc<GitRepositoryCache>) -> Self {
        self.git = Some(cache);
        self
    }
}

impl Default for HttpMarketFetcher {
    fn default() -> Self {
        Self::new().unwrap_or_else(|_| Self {
            client: reqwest::Client::new(),
            git: None,
        })
    }
}

#[async_trait]
impl MarketFetcher for HttpMarketFetcher {
    async fn fetch(
        &self,
        url: &str,
        timeout_ms: u64,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, String> {
        if url.starts_with("git+") {
            let Some(cache) = &self.git else {
                return Err("Git index reads require the mounted repository cache".to_owned());
            };
            return read_git_index(cache, url, max_bytes, cancellation).await;
        }
        let request = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        let operation = async move {
            let mut response = request.send().await.map_err(|error| error.to_string())?;
            if !response.status().is_success() {
                return Err(format!("HTTP {}", response.status().as_u16()));
            }
            if let Some(length) = response.content_length()
                && length > max_bytes as u64
            {
                return Err(format!("body exceeds {max_bytes} bytes"));
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
                if body.len() + chunk.len() > max_bytes {
                    return Err(format!("body exceeds {max_bytes} bytes"));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        };
        let deadline = Duration::from_millis(timeout_ms);
        let timeout = format!("timed out after {timeout_ms}ms");
        match cancellation {
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => Err("Plugin market disposed".to_owned()),
                result = tokio::time::timeout(deadline, operation) => match result {
                    Ok(result) => result,
                    Err(_) => Err(timeout),
                },
            },
            None => match tokio::time::timeout(deadline, operation).await {
                Ok(result) => result,
                Err(_) => Err(timeout),
            },
        }
    }
}

async fn read_git_index(
    cache: &GitRepositoryCache,
    url: &str,
    max_bytes: usize,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<u8>, String> {
    let source = parse_git_market_index_source(url).map_err(|error| error.to_string())?;
    match cache
        .read_index(
            &source.repository,
            source.git_ref.as_deref(),
            &source.path,
            max_bytes,
            cancellation,
        )
        .await
    {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Err(format!("No regular index file at {}", source.path)),
        Err(failure) => Err(match failure.reason {
            DetailFailureReason::Denied => {
                "Git could not read the repository. Check Host Git authentication, repository permissions, and the branch or commit".to_owned()
            }
            DetailFailureReason::GitUnavailable => "Git is unavailable on the Host".to_owned(),
            DetailFailureReason::Network => "Git could not connect to the repository".to_owned(),
            DetailFailureReason::TooLarge => {
                "The Git index file or repository exceeds its size limit".to_owned()
            }
            DetailFailureReason::Invalid => "Git could not read the index file on the Host".to_owned(),
        }),
    }
}
