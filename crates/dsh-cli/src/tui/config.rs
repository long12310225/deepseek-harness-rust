//! CLI configuration shared by the interactive app and the setup wizard.
//!
//! The selected provider, model, endpoint, and credential reference live in a
//! small JSON document (`./dsh-cli.json` or `<DSH_HOME>/cli.json`). The secret
//! itself lives in the Harness credential document (`<DSH_HOME>/.credentials.yaml`)
//! and is never written to the JSON file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use dsh_credentials::{CredentialProviderConfig, CredentialRef, LocalCredentialProvider};
use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, StreamChunk};
use dsh_llm_deepseek::{DeepSeekAdapter, DeepSeekConfig, DshExtensions};
use dsh_llm_openai::{OpenAiAdapter, OpenAiConfig};
use dsh_types::LlmFailure;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Provider route used when the user configured nothing.
pub const DEFAULT_PROVIDER: &str = "deepseek-official";
/// Model used when the user configured nothing.
pub const DEFAULT_MODEL: &str = "deepseek-v4-flash";

/// One selectable model service.
#[derive(Clone, Copy, Debug)]
pub struct ProviderSpec {
    /// Provider route id.
    pub id: &'static str,
    /// Menu label.
    pub label: &'static str,
    /// Default endpoint.
    pub base_url: &'static str,
    /// Environment/credential reference holding the key.
    pub credential: &'static str,
    /// Suggested models.
    pub models: &'static [&'static str],
}

/// The provider services the setup menu offers.
pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "deepseek-official",
        label: "DeepSeek 官方",
        base_url: "https://api.deepseek.com/anthropic",
        credential: "DEEPSEEK_API_KEY",
        models: &[
            "deepseek-v4-flash",
            "deepseek-v4-pro",
            "deepseek-chat",
            "deepseek-reasoner",
        ],
    },
    ProviderSpec {
        id: "deepseek",
        label: "DeepSeek (OpenAI 兼容)",
        base_url: "https://api.deepseek.com/v1",
        credential: "DEEPSEEK_API_KEY",
        models: &["deepseek-chat", "deepseek-reasoner"],
    },
    ProviderSpec {
        id: "openai",
        label: "OpenAI 兼容",
        base_url: "https://api.openai.com/v1",
        credential: "OPENAI_API_KEY",
        models: &["gpt-4o", "gpt-4o-mini"],
    },
];

/// Resolve a provider spec by route id.
#[must_use]
pub fn provider_spec(id: &str) -> &'static ProviderSpec {
    PROVIDERS
        .iter()
        .find(|spec| spec.id == id)
        .unwrap_or(&PROVIDERS[0])
}

/// The persisted CLI configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliConfig {
    /// Schema marker.
    #[serde(default = "config_version")]
    pub version: u32,
    /// Provider route id.
    #[serde(default = "default_provider")]
    pub provider: String,
    /// Model id.
    #[serde(default = "default_model")]
    pub model: String,
    /// Endpoint root.
    #[serde(default)]
    pub base_url: String,
    /// Credential reference.
    #[serde(default)]
    pub credential: String,
}

fn config_version() -> u32 {
    1
}

fn default_provider() -> String {
    DEFAULT_PROVIDER.to_owned()
}

fn default_model() -> String {
    DEFAULT_MODEL.to_owned()
}

impl Default for CliConfig {
    fn default() -> Self {
        let spec = provider_spec(DEFAULT_PROVIDER);
        Self {
            version: 1,
            provider: spec.id.to_owned(),
            model: DEFAULT_MODEL.to_owned(),
            base_url: spec.base_url.to_owned(),
            credential: spec.credential.to_owned(),
        }
    }
}

impl CliConfig {
    /// Fill endpoint and credential facts from the provider when they are blank.
    pub fn normalize(&mut self) {
        let spec = provider_spec(&self.provider);
        if self.base_url.trim().is_empty() {
            self.base_url = spec.base_url.to_owned();
        }
        if self.credential.trim().is_empty() {
            self.credential = spec.credential.to_owned();
        }
        if self.model.trim().is_empty() {
            self.model = spec
                .models
                .first()
                .map_or_else(default_model, |model| (*model).to_owned());
        }
    }
}

/// Environment variable naming an explicit config file.
pub const CONFIG_PATH_ENV: &str = "DSH_CLI_CONFIG";

/// The user-global config path under the Harness home.
#[must_use]
pub fn home_config_path() -> PathBuf {
    crate::launcher::dsh_home()
        .unwrap_or_else(|| PathBuf::from(".dsh"))
        .join("cli.json")
}

/// The project-local config path.
#[must_use]
pub fn local_config_path() -> PathBuf {
    PathBuf::from("dsh-cli.json")
}

/// The config path the app reads: explicit env, then project, then home.
#[must_use]
pub fn resolve_config_path() -> PathBuf {
    if let Some(path) = std::env::var_os(CONFIG_PATH_ENV).filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let local = local_config_path();
    if local.is_file() {
        return local;
    }
    home_config_path()
}

/// Read the CLI config, falling back to defaults.
#[must_use]
pub fn load() -> CliConfig {
    let path = resolve_config_path();
    let mut config = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<CliConfig>(&text).ok())
        .unwrap_or_default();
    config.normalize();
    if let Ok(provider) = std::env::var("DSH_PROVIDER")
        && !provider.trim().is_empty()
    {
        config.provider = provider;
        let spec = provider_spec(&config.provider);
        config.credential = spec.credential.to_owned();
        config.base_url = spec.base_url.to_owned();
    }
    if let Ok(model) = std::env::var("DSH_MODEL")
        && !model.trim().is_empty()
    {
        config.model = model;
    }
    if let Ok(base_url) = std::env::var("DEEPSEEK_BASE_URL")
        && !base_url.trim().is_empty()
        && config.provider == "deepseek-official"
    {
        config.base_url = base_url;
    }
    if let Ok(base_url) = std::env::var("OPENAI_BASE_URL")
        && !base_url.trim().is_empty()
        && config.provider != "deepseek-official"
    {
        config.base_url = base_url;
    }
    config.normalize();
    config
}

/// Write a config document, creating its parent directory.
pub fn save(config: &CliConfig, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(config)
        .map_err(|error| format!("cannot encode config: {error}"))?;
    std::fs::write(path, format!("{text}\n"))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Resolve a credential reference through the Harness credential layers.
#[must_use]
pub fn resolve_credential(reference: &str) -> Option<String> {
    let reference = CredentialRef::parse(reference).ok()?;
    let config = CredentialProviderConfig {
        dsh_home: crate::launcher::dsh_home(),
        ..CredentialProviderConfig::default()
    };
    let provider = LocalCredentialProvider::open(config).ok()?;
    provider
        .resolve(&reference)
        .ok()
        .flatten()
        .map(|credential| credential.value)
}

/// Store one credential in the Harness credential document.
pub fn store_credential(reference: &str, value: &str) -> Result<(), String> {
    let reference = CredentialRef::parse(reference)
        .map_err(|error| format!("invalid credential reference: {error}"))?;
    let config = CredentialProviderConfig {
        dsh_home: crate::launcher::dsh_home(),
        watch: false,
        ..CredentialProviderConfig::default()
    };
    let mut provider = LocalCredentialProvider::open(config)
        .map_err(|error| format!("cannot open credentials: {error}"))?;
    provider
        .set(&reference, value)
        .map_err(|error| format!("cannot store credential: {error}"))
}

/// Build the selected adapter, or a deterministic failing adapter when the
/// credential is absent so the terminal can still start and explain the fix.
#[must_use]
pub fn build_adapter(config: &CliConfig) -> Arc<dyn LlmAdapter> {
    let Some(api_key) = resolve_credential(&config.credential) else {
        return Arc::new(FailingAdapter {
            provider: config.provider.clone(),
            failure: LlmFailure {
                code: "MISSING_CREDENTIAL".to_owned(),
                message: format!(
                    "llm-{}: no API key for provider route \"{}\"; run `dsh --setup` to choose a model and store the key",
                    config.provider, config.provider
                ),
                status: None,
                provider_retry_after_ms: None,
                request_id: None,
                offload_images: None,
            },
        });
    };
    if config.provider == "deepseek-official" {
        Arc::new(DeepSeekAdapter::new(DeepSeekConfig {
            base_url: config.base_url.clone(),
            api_key,
            max_tokens: 256_000,
            thinking: true,
            effort: None,
            product: "deepseek-harness-rust/0.1.0".to_owned(),
            user_id: None,
            extensions: DshExtensions::default(),
        }))
    } else {
        Arc::new(OpenAiAdapter::new(OpenAiConfig {
            provider: config.provider.clone(),
            base_url: config.base_url.clone(),
            api_key,
            max_tokens: 256_000,
            headers: Vec::new(),
        }))
    }
}

/// An adapter whose first request fails with a fixed structured failure.
struct FailingAdapter {
    provider: String,
    failure: LlmFailure,
}

#[async_trait]
impl LlmAdapter for FailingAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn stream(
        &self,
        _options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
        Err(self.failure.clone())
    }
}

/// A JSON view of the config for `/status`.
#[must_use]
pub fn status_document(config: &CliConfig) -> serde_json::Value {
    json!({
        "provider": config.provider,
        "model": config.model,
        "baseUrl": config.base_url,
        "credential": config.credential,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_select_the_deepseek_route() {
        let config = CliConfig::default();
        assert_eq!(config.provider, "deepseek-official");
        assert_eq!(config.model, DEFAULT_MODEL);
        assert_eq!(config.credential, "DEEPSEEK_API_KEY");
    }

    #[test]
    fn normalize_fills_missing_fields_from_the_provider() {
        let mut config = CliConfig {
            provider: "openai".to_owned(),
            model: String::new(),
            base_url: String::new(),
            credential: String::new(),
            version: 1,
        };
        config.normalize();
        assert_eq!(config.base_url, "https://api.openai.com/v1");
        assert_eq!(config.credential, "OPENAI_API_KEY");
        assert_eq!(config.model, "gpt-4o");
    }

    #[test]
    fn round_trips_through_json() {
        let config = CliConfig::default();
        let text = serde_json::to_string(&config).expect("encode");
        let decoded: CliConfig = serde_json::from_str(&text).expect("decode");
        assert_eq!(decoded.provider, config.provider);
        assert_eq!(decoded.model, config.model);
    }

    #[test]
    fn unknown_provider_falls_back_to_the_default() {
        assert_eq!(provider_spec("nope").id, DEFAULT_PROVIDER);
    }
}
