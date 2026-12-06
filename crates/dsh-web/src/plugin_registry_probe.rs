//! The `pluginRegistryProbe` Remote namespace.
//!
//! Ports `packages/client/ui-plugin-manager/src/index.ts`: race the public npm
//! registry ping endpoints, return the first successful registry root, cache
//! the winning (or unavailable) answer for five minutes, and return `null`
//! when probing is disabled or every registry fails.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use serde_json::{Map, Value};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `pluginRegistryProbe` namespace method this host implements.
pub const PLUGIN_REGISTRY_PROBE_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "pluginRegistryProbe/fastest",
    parameters: &[],
    required: &[],
    stream: false,
}];

/// The default per-request probe deadline.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// The default cache lifetime for a winning or unavailable result.
pub const DEFAULT_PROBE_CACHE_TTL: Duration = Duration::from_secs(300);

/// One host-side registry race.
#[async_trait]
pub trait RegistryProbe: Send + Sync {
    /// The first registry root that answered, or `None` when none did.
    ///
    /// # Errors
    ///
    /// The probe service itself failed; the namespace maps this to a null
    /// answer like the oracle's internal `Promise.any` rejection.
    async fn probe(&self) -> Result<Option<String>, String>;
}

/// A live probe over the two public npm registries.
pub struct LiveRegistryProbe {
    client: reqwest::Client,
    endpoints: Vec<(String, String)>,
    timeout: Duration,
}

impl std::fmt::Debug for LiveRegistryProbe {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveRegistryProbe")
            .field("endpoints", &self.endpoints)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for LiveRegistryProbe {
    fn default() -> Self {
        let endpoints = vec![
            (
                "https://registry.npmjs.org/".to_owned(),
                "https://registry.npmjs.org/-/ping".to_owned(),
            ),
            (
                "https://registry.npmmirror.com/".to_owned(),
                "https://registry.npmmirror.com/-/ping".to_owned(),
            ),
        ];
        Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
            endpoints,
            timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }
}

impl LiveRegistryProbe {
    /// Build the default probe.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the (registry root, ping URL) pairs and deadline.
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: Vec<(String, String)>, timeout: Duration) -> Self {
        self.endpoints = endpoints;
        self.timeout = timeout;
        self
    }

    /// The registry root of one ping URL (`new URL('/', endpoint).href`).
    #[must_use]
    pub fn registry_root(endpoint: &str) -> String {
        let Some(scheme) = endpoint.find("://") else {
            return endpoint.to_owned();
        };
        let after = &endpoint[scheme + 3..];
        let host_end = after.find('/').unwrap_or(after.len());
        format!("{}/", &endpoint[..scheme + 3 + host_end])
    }
}

#[async_trait]
impl RegistryProbe for LiveRegistryProbe {
    async fn probe(&self) -> Result<Option<String>, String> {
        let mut probes = FuturesUnordered::new();
        for (registry, ping) in &self.endpoints {
            let client = self.client.clone();
            let ping = ping.clone();
            let registry = registry.clone();
            let timeout = self.timeout;
            probes.push(async move {
                let response = client
                    .get(&ping)
                    .timeout(timeout)
                    .send()
                    .await
                    .map_err(|error| error.to_string())?;
                if !response.status().is_success() {
                    return Err(format!("registry ping returned HTTP {}", response.status()));
                }
                Ok::<String, String>(registry)
            });
        }
        while let Some(result) = probes.next().await {
            if let Ok(registry) = result {
                return Ok(Some(registry));
            }
        }
        Ok(None)
    }
}

type Cache = Mutex<Option<(Option<String>, Instant)>>;

/// The `pluginRegistryProbe` namespace.
#[derive(Clone)]
pub struct PluginRegistryProbeApi {
    probe: Option<Arc<dyn RegistryProbe>>,
    enabled: bool,
    ttl: Duration,
    cache: Arc<Cache>,
}

impl std::fmt::Debug for PluginRegistryProbeApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginRegistryProbeApi")
            .field("enabled", &self.enabled)
            .field("ttl", &self.ttl)
            .finish()
    }
}

impl PluginRegistryProbeApi {
    /// A disabled probe (always answers `null`).
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            probe: None,
            enabled: false,
            ttl: DEFAULT_PROBE_CACHE_TTL,
            cache: Arc::new(Mutex::new(None)),
        }
    }

    /// The production probe over the public registries.
    #[must_use]
    pub fn live() -> Self {
        Self::with_probe(Arc::new(LiveRegistryProbe::new()))
    }

    /// Mount one probe implementation.
    #[must_use]
    pub fn with_probe(probe: Arc<dyn RegistryProbe>) -> Self {
        Self {
            probe: Some(probe),
            enabled: true,
            ttl: DEFAULT_PROBE_CACHE_TTL,
            cache: Arc::new(Mutex::new(None)),
        }
    }

    /// Override the cache lifetime.
    #[must_use]
    pub fn with_cache_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Dispatch one `pluginRegistryProbe` endpoint.
    ///
    /// # Errors
    ///
    /// An unknown endpoint or a not-mounted/disabled probe is unavailable.
    pub async fn call(
        &self,
        endpoint: &str,
        _args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        if endpoint != "pluginRegistryProbe/fastest" {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        }
        let Some(probe) = &self.probe else {
            return Ok(Value::Null);
        };
        if !self.enabled {
            return Ok(Value::Null);
        }
        if let Some((cached, at)) = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            && at.elapsed() < self.ttl
        {
            return Ok(cached.map_or(Value::Null, Value::String));
        }
        let result = probe.probe().await.unwrap_or(None);
        *self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((result.clone(), Instant::now()));
        Ok(result.map_or(Value::Null, Value::String))
    }
}

impl Default for PluginRegistryProbeApi {
    fn default() -> Self {
        Self::disabled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixed {
        result: Option<&'static str>,
        error: bool,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl RegistryProbe for Fixed {
        async fn probe(&self) -> Result<Option<String>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.error {
                Err("offline".to_owned())
            } else {
                Ok(self.result.map(str::to_owned))
            }
        }
    }

    fn probe(result: Option<&'static str>, error: bool) -> Arc<Fixed> {
        Arc::new(Fixed {
            result,
            error,
            calls: AtomicUsize::new(0),
        })
    }

    #[tokio::test]
    async fn returns_the_winner_and_caches_it() {
        let source = probe(Some("https://registry.npmjs.org/"), false);
        let api = PluginRegistryProbeApi::with_probe(source.clone());
        let first = api
            .call("pluginRegistryProbe/fastest", &Map::new())
            .await
            .expect("fastest");
        assert_eq!(first, "https://registry.npmjs.org/");
        let second = api
            .call("pluginRegistryProbe/fastest", &Map::new())
            .await
            .expect("cached");
        assert_eq!(second, first);
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_disabled_or_failed_probe_answers_null() {
        let disabled = PluginRegistryProbeApi::disabled();
        assert_eq!(
            disabled
                .call("pluginRegistryProbe/fastest", &Map::new())
                .await
                .expect("disabled"),
            Value::Null
        );
        let source = probe(None, true);
        let api = PluginRegistryProbeApi::with_probe(source.clone());
        assert_eq!(
            api.call("pluginRegistryProbe/fastest", &Map::new())
                .await
                .expect("failed"),
            Value::Null
        );
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
        let unknown = api
            .call("pluginRegistryProbe/nope", &Map::new())
            .await
            .expect_err("unknown");
        assert_eq!(unknown.code, "gateway/invocation-unavailable");
    }

    #[test]
    fn registry_roots_strip_the_ping_path() {
        assert_eq!(
            LiveRegistryProbe::registry_root("https://registry.npmjs.org/-/ping"),
            "https://registry.npmjs.org/"
        );
        assert_eq!(
            LiveRegistryProbe::registry_root("https://registry.npmmirror.com/-/ping"),
            "https://registry.npmmirror.com/"
        );
        assert_eq!(LiveRegistryProbe::registry_root("plain"), "plain");
    }
}
