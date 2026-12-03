//! Bounded HTTP GET for detail files, following redirects within one origin.
//!
//! Ports `fetchBody` from `packages/util/plugin-detail/src/files.ts`.

use crate::files::{DetailFetchError, DetailFetcher};
use async_trait::async_trait;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Redirects followed within the original origin.
const MAX_REDIRECTS: usize = 3;

/// Reads detail files over HTTP(S).
#[derive(Clone, Debug)]
pub struct HttpDetailFetcher {
    client: reqwest::Client,
}

impl HttpDetailFetcher {
    /// Build a client that follows no redirect automatically.
    ///
    /// # Errors
    ///
    /// The HTTP client could not be constructed.
    pub fn new() -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { client })
    }

    /// Mount one preconfigured client.
    #[must_use]
    pub fn from_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

impl Default for HttpDetailFetcher {
    fn default() -> Self {
        Self::new().unwrap_or_else(|_| Self {
            client: reqwest::Client::new(),
        })
    }
}

#[async_trait]
impl DetailFetcher for HttpDetailFetcher {
    async fn get(
        &self,
        url: &str,
        max_bytes: usize,
        timeout_ms: u64,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, DetailFetchError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let Ok(original) = Url::parse(url) else {
            return Err(DetailFetchError::Network(format!(
                "Could not fetch {url}: not an absolute URL"
            )));
        };
        let mut target = original.clone();
        for _ in 0..=MAX_REDIRECTS {
            let response = guarded(
                deadline,
                cancellation,
                self.client.get(target.as_str()).send(),
                "Could not fetch",
                target.as_str(),
            )
            .await?;
            let status = response.status();
            if status.is_redirection() {
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                else {
                    return Err(DetailFetchError::Status(status.as_u16()));
                };
                let Ok(next) = target.join(location) else {
                    return Err(DetailFetchError::Status(status.as_u16()));
                };
                if next.origin() != original.origin() {
                    return Err(DetailFetchError::Status(status.as_u16()));
                }
                target = next;
                continue;
            }
            if !status.is_success() {
                return Err(DetailFetchError::Status(status.as_u16()));
            }
            if let Some(length) = response.content_length()
                && length > max_bytes as u64
            {
                return Err(DetailFetchError::TooLarge);
            }
            let mut response = response;
            let mut body = Vec::new();
            loop {
                let chunk = guarded(
                    deadline,
                    cancellation,
                    response.chunk(),
                    "Could not read",
                    target.as_str(),
                )
                .await?;
                let Some(chunk) = chunk else {
                    break;
                };
                if body.len() + chunk.len() > max_bytes {
                    return Err(DetailFetchError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            return Ok(body);
        }
        Err(DetailFetchError::Status(302))
    }
}

async fn guarded<T, E>(
    deadline: Instant,
    cancellation: Option<&CancellationToken>,
    future: impl std::future::Future<Output = Result<T, E>>,
    action: &str,
    target: &str,
) -> Result<T, DetailFetchError>
where
    E: std::fmt::Display,
{
    tokio::pin!(future);
    let outcome = match cancellation {
        Some(token) => {
            tokio::select! {
                biased;
                () = token.cancelled() => Guard::Cancelled,
                result = tokio::time::timeout_at(deadline, &mut future) => {
                    match result {
                        Ok(result) => Guard::Inner(result),
                        Err(_) => Guard::Timeout,
                    }
                }
            }
        }
        None => match tokio::time::timeout_at(deadline, &mut future).await {
            Ok(result) => Guard::Inner(result),
            Err(_) => Guard::Timeout,
        },
    };
    match outcome {
        Guard::Inner(Ok(value)) => Ok(value),
        Guard::Inner(Err(error)) => Err(DetailFetchError::Network(format!(
            "{action} {target}: {error}"
        ))),
        Guard::Timeout => Err(DetailFetchError::Network(format!(
            "{action} {target}: timed out"
        ))),
        Guard::Cancelled => Err(DetailFetchError::Cancelled),
    }
}

enum Guard<T> {
    Inner(T),
    Timeout,
    Cancelled,
}
