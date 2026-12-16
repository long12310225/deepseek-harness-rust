//! Catalog entries, provider routes, exact-route metadata, and the wire views
//! the Web client consumes.
//!
//! Ported from the pinned oracle's `@deepseek-ai/dsh-llm` model vocabulary
//! (`LlmModelInfo`, `LlmModelContext`, `LlmModelReasoningInfo`,
//! `LlmResolvedModelInfo`, `LlmModelBadge`), from `@deepseek-ai/dsh-llm-deepseek`
//! (`DeepSeekCatalogModel`, `DeepSeekConnectionOptions`), and from
//! `@deepseek-ai/dsh-api-session-controller`'s `ModelCatalog` / `ModelSelection`
//! Remote result.
//!
//! Every field the oracle makes optional is optional here and skipped from the
//! wire when absent, because the browser distinguishes an omitted capability
//! from a declared one. `pricing` has no field: the pinned oracle never reads
//! pi-ai's cost metadata (`replay.ts` zeroes it, and no consumer reports
//! spend), so a price would be an invented fact.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::CatalogError;

/// One provider model modality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelModality {
    /// Text input.
    Text,
    /// Image input.
    Image,
}

impl ModelModality {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
        }
    }
}

/// The `systemPromptUpdate` capability of one exact route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemPromptUpdate {
    /// The endpoint reads the latest `system` message at any position as the
    /// complete effective system prompt.
    InHistory,
}

impl SystemPromptUpdate {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InHistory => "in-history",
        }
    }

    /// Parse the wire spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        (value == "in-history").then_some(Self::InHistory)
    }
}

/// The `toolUpdate` capability of one exact route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolUpdate {
    /// The endpoint reads mid-conversation tool additions and removals.
    InHistory,
    /// The endpoint activates a deferred tool from a later addition block.
    AdditionOnly,
}

impl ToolUpdate {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InHistory => "in-history",
            Self::AdditionOnly => "addition-only",
        }
    }

    /// Parse the wire spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "in-history" => Some(Self::InHistory),
            "addition-only" => Some(Self::AdditionOnly),
            _ => None,
        }
    }
}

/// Emphasis of a model badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelBadgeTone {
    /// A plain fact.
    Neutral,
    /// A highlighted model.
    Info,
    /// A benefit.
    Success,
    /// Something that asks for attention.
    Warning,
}

/// One literal, or translations keyed by lowercase language id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LocalizedText {
    /// A literal label.
    Literal(String),
    /// Translations by language id; a map must carry `en`.
    Localized(BTreeMap<String, String>),
}

impl LocalizedText {
    /// Resolve one language, falling back to English.
    #[must_use]
    pub fn resolve(&self, language: &str) -> Option<&str> {
        match self {
            Self::Literal(text) => Some(text),
            Self::Localized(texts) => texts
                .get(language)
                .or_else(|| texts.get("en"))
                .map(String::as_str),
        }
    }
}

/// Short provider-authored label a selector shows beside one advertised model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelBadge {
    /// One literal or its translations.
    pub text: LocalizedText,
    /// Emphasis of the label.
    pub tone: ModelBadgeTone,
}

/// Display metadata for one advertised model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    /// Provider route that owns this entry.
    pub provider: String,
    /// Model id passed to a request.
    pub id: String,
    /// Human-readable name for selectors.
    pub name: String,
    /// Optional user-facing distinction from otherwise similar models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Accepted request modalities; absent means unknown, while an explicit
    /// omission is negative capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<ModelModality>>,
    /// Selector label advertised by catalog discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<ModelBadge>,
    /// Selectable reasoning efforts for this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoningInfo>,
}

/// Provider-owned context capacity for one exact route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelContext {
    /// Maximum combined request and response context in tokens.
    pub context_window: u64,
}

/// Display metadata for one adapter-owned reasoning effort.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningEffortInfo {
    /// Stable value accepted by a request.
    pub id: String,
    /// Human-readable effort name.
    pub name: String,
    /// Optional user-facing distinction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Selectable reasoning efforts for one exact route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelReasoningInfo {
    /// Supported efforts from least to greatest selectable effort.
    pub efforts: Vec<ReasoningEffortInfo>,
    /// Adapter-configured default materialized when callers omit an effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// Exact-route model metadata resolved by its owning adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedModelInfo {
    /// Provider route that owns this entry.
    pub provider: String,
    /// Requested model id.
    pub id: String,
    /// Human-readable name for selectors.
    pub name: String,
    /// Optional user-facing distinction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Accepted request modalities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<ModelModality>>,
    /// Selector label; exact-route resolution never carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<ModelBadge>,
    /// Provider-owned context capacity when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ModelContext>,
    /// Per-request output cap materialized when callers omit one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_max_tokens: Option<u64>,
    /// Adapter-owned selectable reasoning levels when exposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoningInfo>,
    /// Declared mid-conversation system prompt handling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_update: Option<SystemPromptUpdate>,
    /// Declared mid-conversation tool declaration handling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_update: Option<ToolUpdate>,
}

/// Complete model selection for one Session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelection {
    /// Provider route key.
    pub provider: String,
    /// Provider-owned model id.
    pub model: String,
    /// Adapter-owned reasoning effort; omission follows the provider default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl ModelSelection {
    /// Build a selection with no reasoning effort.
    #[must_use]
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            reasoning_effort: None,
        }
    }
}

/// Display metadata for one registered provider route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInfo {
    /// Provider route key.
    pub id: String,
    /// Human-readable provider name.
    pub name: String,
}

/// How a route treats reasoning when a request omits an effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingPolicy {
    /// Thinking stays selectable through the route's efforts.
    #[default]
    Enabled,
    /// Every request is limited to `off`.
    Disabled,
}

/// The selectable effort a route materializes when a request omits one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffortLevel {
    /// No reasoning.
    Off,
    /// Routine or latency-sensitive work.
    Low,
    /// The default balance for most tasks.
    #[default]
    High,
    /// The hardest quality-first tasks.
    Max,
}

impl ReasoningEffortLevel {
    /// The effort id this level names.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

/// One advisory catalog entry, as a deployment may declare it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    /// Wire model id accepted by the configured endpoint.
    pub id: String,
    /// Selector label; defaults to the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional selector detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Known combined request/response context capacity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Per-request output cap; omission falls back to the route's cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Accepted request modalities; omission is text-only.
    #[serde(default = "default_text_modalities")]
    pub input_modalities: Vec<ModelModality>,
    /// Declared mid-conversation system prompt handling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_update: Option<SystemPromptUpdate>,
    /// Declared mid-conversation tool declaration handling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_update: Option<ToolUpdate>,
    /// Per-model reasoning declaration; omission uses the route's reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoningInfo>,
    /// Selector badge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<ModelBadge>,
}

impl CatalogModel {
    /// Build one entry with only the required fields.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            description: None,
            context_window: None,
            max_tokens: None,
            input_modalities: default_text_modalities(),
            system_prompt_update: None,
            tool_update: None,
            reasoning: None,
            badge: None,
        }
    }

    /// Set the selector label.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the context window.
    #[must_use]
    pub fn with_context_window(mut self, context_window: u64) -> Self {
        self.context_window = Some(context_window);
        self
    }

    /// Set the accepted modalities.
    #[must_use]
    pub fn with_input_modalities(mut self, modalities: Vec<ModelModality>) -> Self {
        self.input_modalities = modalities;
        self
    }
}

fn default_text_modalities() -> Vec<ModelModality> {
    vec![ModelModality::Text]
}

/// One provider route and the models it ships.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRoute {
    /// Provider route key used by requests.
    pub id: String,
    /// Human-readable provider name for selectors.
    pub name: String,
    /// Endpoint used when a profile sets none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base_url: Option<String>,
    /// Environment variables that relocate the endpoint, in lookup order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_url_env: Vec<String>,
    /// Environment variables holding the request credential, in lookup order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_key_env: Vec<String>,
    /// Context capacity used when a model has no exact value.
    #[serde(default = "crate::catalog::default_context_window")]
    pub default_context_window: u64,
    /// Per-request output cap used when a model has no exact value.
    #[serde(default = "crate::catalog::default_max_tokens")]
    pub max_tokens: u64,
    /// Whether the route exposes selectable reasoning at all.
    #[serde(default)]
    pub thinking: ThinkingPolicy,
    /// Effort materialized when a request omits one.
    #[serde(default)]
    pub reasoning_effort: ReasoningEffortLevel,
    /// Advisory catalog entries, in selector order.
    #[serde(default)]
    pub models: Vec<CatalogModel>,
}

impl ProviderRoute {
    /// Build one route with the required identity fields and no models.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            default_base_url: None,
            base_url_env: Vec::new(),
            api_key_env: Vec::new(),
            default_context_window: crate::catalog::default_context_window(),
            max_tokens: crate::catalog::default_max_tokens(),
            thinking: ThinkingPolicy::Enabled,
            reasoning_effort: ReasoningEffortLevel::High,
            models: Vec::new(),
        }
    }
}

/// The wire result of the `session/modelCatalog` Remote method.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogView {
    /// Default used by an unconfigured Session.
    pub default: ModelSelection,
    /// Provider routes with at least one currently available model.
    pub routable_providers: Vec<String>,
    /// One group per routable provider.
    pub groups: Vec<ModelCatalogGroup>,
    /// One entry per provider whose catalog lookup failed.
    pub failures: Vec<ModelCatalogFailure>,
}

/// One provider and its successfully loaded model catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogGroup {
    /// Provider route key.
    pub id: String,
    /// Human-readable provider name.
    pub name: String,
    /// Models displayed inside the group.
    pub models: Vec<ModelInfo>,
}

/// One provider whose model catalog lookup failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogFailure {
    /// Provider route key.
    pub id: String,
    /// Human-readable provider name.
    pub name: String,
    /// The failure message.
    pub message: String,
}

impl ModelCatalogFailure {
    /// Build one failure from a catalog error.
    #[must_use]
    pub fn from_error(
        id: impl Into<String>,
        name: impl Into<String>,
        error: &CatalogError,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            message: error.message(),
        }
    }
}
