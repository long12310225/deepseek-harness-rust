//! Host-side response comparison for pinned model files on Hugging
//! Face-compatible origins.
//!
//! Ports `model-sources.ts`. The first origin whose HEAD probe succeeds wins;
//! every probe is still joined, and a timeout or all-failure preserves the
//! configured order so the download can fall back.

use async_trait::async_trait;
use futures::stream::{FuturesUnordered, StreamExt};
use std::collections::HashSet;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use url::Url;

/// One HEAD probe against a candidate origin.
#[async_trait]
pub trait ModelProber: Send + Sync {
    /// Return `true` for a successful response, `false` for an HTTP error, and
    /// `Err` for a transport error. The probe must honor cancellation.
    async fn probe(
        &self,
        url: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Result<bool, String>;
}

/// A preparation failure before a download starts.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelSourceError {
    /// The caller cancelled preparation.
    #[error("model preparation was cancelled")]
    Cancelled,
    /// The asset URL is not absolute.
    #[error("invalid model asset URL: {0}")]
    InvalidUrl(String),
}

/// Order candidate download URLs by the first successful HEAD response.
///
/// # Errors
///
/// [`ModelSourceError::InvalidUrl`] for a non-absolute asset URL, and
/// [`ModelSourceError::Cancelled`] when the caller cancels (after every probe
/// has settled).
pub async fn order_model_sources(
    prober: &dyn ModelProber,
    asset_url: &str,
    origins: &[String],
    timeout_ms: u64,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<String>, ModelSourceError> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(ModelSourceError::Cancelled);
    }
    let asset =
        Url::parse(asset_url).map_err(|_| ModelSourceError::InvalidUrl(asset_url.to_owned()))?;
    let path = asset.path();
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for origin in origins {
        let url = format!("{}{path}", origin.trim_end_matches('/'));
        if seen.insert(url.clone()) {
            urls.push(url);
        }
    }
    if urls.len() <= 1 {
        return Ok(urls);
    }
    let probe_cancel = CancellationToken::new();
    let mut probes = FuturesUnordered::new();
    for (index, url) in urls.iter().enumerate() {
        let token = probe_cancel.clone();
        probes.push(async move {
            let result = prober.probe(url, Some(&token)).await;
            (index, matches!(result, Ok(true)))
        });
    }
    let mut preferred = None;
    let mut timed_out = false;
    let mut caller_cancelled = false;
    let mut timeout = Box::pin(tokio::time::sleep(Duration::from_millis(timeout_ms)));
    loop {
        tokio::select! {
            biased;
            () = wait_cancel(cancellation), if !caller_cancelled => {
                caller_cancelled = true;
                probe_cancel.cancel();
                break;
            }
            () = &mut timeout, if !timed_out => {
                timed_out = true;
                probe_cancel.cancel();
                break;
            }
            item = probes.next() => {
                match item {
                    Some((index, true)) => {
                        if preferred.is_none() {
                            preferred = Some(index);
                        }
                    }
                    Some((_, false)) => {}
                    None => break,
                }
            }
        }
    }
    while let Some((index, ok)) = probes.next().await {
        if ok && preferred.is_none() && !timed_out && !caller_cancelled {
            preferred = Some(index);
        }
    }
    drop(probes);
    if caller_cancelled || cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(ModelSourceError::Cancelled);
    }
    Ok(match preferred {
        None => urls,
        Some(index) => {
            let mut ordered = vec![urls[index].clone()];
            ordered.extend(
                urls.iter()
                    .enumerate()
                    .filter(|(other, _)| *other != index)
                    .map(|(_, url)| url.clone()),
            );
            ordered
        }
    })
}

async fn wait_cancel(cancellation: Option<&CancellationToken>) {
    match cancellation {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}
