//! The catalog engine: shipped routes, exact-route resolution, context-window
//! lookup, default selection, the browser view, and the JSON extension source.
//!
//! Ported from `@deepseek-ai/dsh-llm-deepseek/src/model-info.ts` +
//! `src/models.ts` + `src/config.ts` (`resolveModels` validation and the
//! `DEFAULT_MODELS` catalog), `@deepseek-ai/dsh-llm/src/index.ts`
//! (`listModels` / `resolveModelInfo` / `isModelInCatalog` normalization and
//! the `NO_ADAPTER` refusal), `@deepseek-ai/dsh-agent-default-model` (the
//! composition default), and `@deepseek-ai/dsh-api-session-controller/src/catalog.ts`
//! (`buildModelCatalog`, including the `routableProviders` filter).
//!
//! ## Shipped routes
//!
//! - `deepseek-official` — "DeepSeek API", the DeepSeek Messages route shipped
//!   by `llm-deepseek-api-key` (`PUBLIC_BASE_URL`, `DEEPSEEK_BASE_URL`,
//!   `DEEPSEEK_API_KEY`).
//! - `deepseek-account` — "DeepSeek Account", the account-token route
//!   (`llm-deepseek-account`); its `/models` listing layers over the same
//!   built-in catalog, so the built-in entries are the shipped floor.
//! - `deepseek` — "DeepSeek", the OpenAI-compatible twin (`llm-pi-ai`) for the
//!   DeepSeek endpoint named in `provider-data.generated.ts`; the same wire
//!   model metadata describes the same endpoint.
//!
//! Any other route (OpenAI, Anthropic, a gateway) is an extension-source entry:
//! the oracle's pi-ai metadata belongs to the installed pi-ai package, which
//! this port does not vendor, and inventing it would be a false capability.
//!
//! ## Default selection
//!
//! The base bundle's `agent-default-model` entry pins `deepseek-official` /
//! `deepseek-flash` with no reasoning effort, so an unconfigured Session gets
//! the route's own default (`high`) rather than a port-chosen value.
//!
//! ## Context-window seam
//!
//! [`ModelCatalog::context_window`] is the lookup the compaction hook needs:
//! it returns the route's exact model capacity, the route default for an
//! uncatalogued model, and `None` for a route this catalog does not describe —
//! never a hardcoded tunable.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::error::CatalogError;
use crate::types::{
    CatalogModel, LocalizedText, ModelBadge, ModelCatalogFailure, ModelCatalogGroup,
    ModelCatalogView, ModelContext, ModelInfo, ModelModality, ModelReasoningInfo, ModelSelection,
    ProviderInfo, ProviderRoute, ReasoningEffortInfo, ReasoningEffortLevel, ResolvedModelInfo,
    SystemPromptUpdate, ThinkingPolicy, ToolUpdate,
};

/// Selectable context capacity of the shipped DeepSeek models, as the official
/// `/models` listing declares it.
pub const OFFICIAL_CONTEXT_WINDOW: u64 = 1_048_576;

/// Context capacity used when a route or model declares none.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 1_000_000;

/// Per-request output cap used when a route or model declares none.
pub const DEFAULT_MAX_TOKENS: u64 = 256_000;

/// Version of the JSON extension-source document this build reads.
pub const SOURCE_VERSION: u32 = 1;

/// Environment variable naming a JSON catalog extension document.
pub const CATALOG_PATH_ENV: &str = "DSH_MODEL_CATALOG";

/// Provider route of the shipped DeepSeek API-key adapter.
pub const DEEPSEEK_OFFICIAL_PROVIDER: &str = "deepseek-official";

/// Provider route of the shipped DeepSeek account adapter.
pub const DEEPSEEK_ACCOUNT_PROVIDER: &str = "deepseek-account";

/// Provider route of the shipped OpenAI-compatible DeepSeek twin.
pub const DEEPSEEK_COMPATIBLE_PROVIDER: &str = "deepseek";

/// Model the base bundle selects for an unconfigured agent.
pub const DEFAULT_MODEL: &str = "deepseek-flash";

/// Retained for schema defaults outside this crate.
#[must_use]
pub fn default_context_window() -> u64 {
    DEFAULT_CONTEXT_WINDOW
}

/// Retained for schema defaults outside this crate.
#[must_use]
pub fn default_max_tokens() -> u64 {
    DEFAULT_MAX_TOKENS
}

/// The four selectable DeepSeek reasoning efforts, verbatim from
/// `model-info.ts`.
const REASONING_EFFORTS: [(&str, &str, &str); 4] = [
    (
        "off",
        "Off",
        "Use for simple tasks that do not need reasoning.",
    ),
    (
        "low",
        "Low",
        "Prefer for routine or latency-sensitive tasks.",
    ),
    ("high", "High", "The default balance for most tasks."),
    ("max", "Max", "Reserve for the hardest quality-first tasks."),
];

/// The one effort a disabled-thinking deployment exposes.
const OFF_ONLY_EFFORT: (&str, &str, &str) = (
    "off",
    "Off",
    "Use for simple tasks that do not need reasoning.",
);

fn effort_info((id, name, description): (&str, &str, &str)) -> ReasoningEffortInfo {
    ReasoningEffortInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        description: Some(description.to_owned()),
    }
}

fn route_reasoning(route: &ProviderRoute) -> ModelReasoningInfo {
    if route.thinking == ThinkingPolicy::Disabled {
        return ModelReasoningInfo {
            efforts: vec![effort_info(OFF_ONLY_EFFORT)],
            default_effort: Some("off".to_owned()),
        };
    }
    ModelReasoningInfo {
        efforts: REASONING_EFFORTS.into_iter().map(effort_info).collect(),
        default_effort: Some(route.reasoning_effort.id().to_owned()),
    }
}

/// The advisory catalog shipped by `llm-deepseek/src/models.ts`.
#[must_use]
pub fn default_models() -> Vec<CatalogModel> {
    vec![
        CatalogModel {
            system_prompt_update: Some(SystemPromptUpdate::InHistory),
            tool_update: Some(ToolUpdate::AdditionOnly),
            input_modalities: vec![ModelModality::Text, ModelModality::Image],
            ..CatalogModel::new("deepseek-flash")
                .with_name("DeepSeek-V4.1-Flash")
                .with_context_window(OFFICIAL_CONTEXT_WINDOW)
        },
        CatalogModel {
            description: Some(
                "Stronger agentic coding, knowledge, and difficult reasoning; suited to complex \
                 or quality-critical tasks at higher cost."
                    .to_owned(),
            ),
            ..CatalogModel::new("deepseek-v4-pro")
                .with_name("DeepSeek-V4-Pro")
                .with_context_window(OFFICIAL_CONTEXT_WINDOW)
        },
    ]
}

fn deepseek_route(provider: &str, name: &str, base_url: &str) -> ProviderRoute {
    ProviderRoute {
        api_key_env: vec!["DEEPSEEK_API_KEY".to_owned()],
        base_url_env: vec!["DEEPSEEK_BASE_URL".to_owned()],
        default_base_url: Some(base_url.to_owned()),
        models: default_models(),
        ..ProviderRoute::new(provider, name)
    }
}

/// A JSON catalog extension document.
///
/// A route whose id already exists replaces that shipped route completely —
/// the oracle's `models` list replaces the served catalog rather than merging
/// entry by entry — and any other route is appended. A `defaultSelection`
/// replaces the composition default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogExtension {
    /// Source-document version; [`SOURCE_VERSION`].
    pub version: u32,
    /// Replacement default selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_selection: Option<ModelSelection>,
    /// Routes to add, or to replace by id.
    #[serde(default)]
    pub routes: Vec<ProviderRoute>,
}

/// The model catalog of one deployment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCatalog {
    routes: BTreeMap<String, ProviderRoute>,
    default_selection: ModelSelection,
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self::shipped()
    }
}

impl ModelCatalog {
    /// The shipped catalog: the base bundle's default selection plus the
    /// DeepSeek routes described at module level.
    #[must_use]
    pub fn shipped() -> Self {
        let mut routes = BTreeMap::new();
        for route in [
            deepseek_route(
                DEEPSEEK_OFFICIAL_PROVIDER,
                "DeepSeek API",
                "https://api.deepseek.com/anthropic",
            ),
            ProviderRoute {
                // The account route authenticates through the account service,
                // not an API-key environment variable.
                api_key_env: Vec::new(),
                ..deepseek_route(
                    DEEPSEEK_ACCOUNT_PROVIDER,
                    "DeepSeek Account",
                    "https://api.deepseek.com/anthropic",
                )
            },
            deepseek_route(
                DEEPSEEK_COMPATIBLE_PROVIDER,
                "DeepSeek",
                "https://api.deepseek.com",
            ),
        ] {
            routes.insert(route.id.clone(), route);
        }
        Self {
            routes,
            default_selection: ModelSelection::new(DEEPSEEK_OFFICIAL_PROVIDER, DEFAULT_MODEL),
        }
    }

    /// Build the shipped catalog and apply one JSON extension document.
    ///
    /// # Errors
    ///
    /// Fails when the document is not valid JSON, declares an unsupported
    /// version, or holds an invalid route or entry.
    pub fn from_json(text: &str) -> Result<Self, CatalogError> {
        let mut catalog = Self::shipped();
        catalog.extend_json(text)?;
        Ok(catalog)
    }

    /// Load one JSON extension document from disk.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or the document is invalid.
    pub fn load_from_path(path: &Path) -> Result<Self, CatalogError> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            CatalogError::invalid(format!("{CATALOG_PATH_ENV} ({}): {error}", path.display()))
        })?;
        Self::from_json(&text)
    }

    /// Load the extension document named by [`CATALOG_PATH_ENV`], when set.
    ///
    /// # Errors
    ///
    /// Fails when the named file cannot be read or its document is invalid.
    pub fn from_env() -> Result<Self, CatalogError> {
        match std::env::var_os(CATALOG_PATH_ENV) {
            None => Ok(Self::shipped()),
            Some(path) => Self::load_from_path(Path::new(&path)),
        }
    }

    /// Apply one JSON extension document in place.
    ///
    /// # Errors
    ///
    /// See [`Self::from_json`].
    pub fn extend_json(&mut self, text: &str) -> Result<(), CatalogError> {
        let extension: CatalogExtension = serde_json::from_str(text).map_err(|error| {
            CatalogError::invalid(format!(
                "model-catalog: cannot parse catalog source: {error}"
            ))
        })?;
        self.extend(extension)
    }

    /// Apply one parsed extension document in place.
    ///
    /// # Errors
    ///
    /// Fails for an unsupported version or an invalid route, entry, or default
    /// selection.
    pub fn extend(&mut self, extension: CatalogExtension) -> Result<(), CatalogError> {
        if extension.version != SOURCE_VERSION {
            return Err(CatalogError::source_version(extension.version));
        }
        let mut routes = self.routes.clone();
        for route in extension.routes {
            validate_route(&route)?;
            routes.insert(route.id.clone(), route);
        }
        let default_selection = match extension.default_selection {
            None => self.default_selection.clone(),
            Some(selection) => {
                if selection.provider.trim().is_empty() || selection.model.trim().is_empty() {
                    return Err(CatalogError::invalid(
                        "model-catalog: defaultSelection provider and model must be non-empty",
                    ));
                }
                selection
            }
        };
        self.routes = routes;
        self.default_selection = default_selection;
        Ok(())
    }

    /// The default selection an unconfigured agent receives.
    #[must_use]
    pub fn default_selection(&self) -> &ModelSelection {
        &self.default_selection
    }

    /// One provider route, when this catalog ships or was given it.
    #[must_use]
    pub fn route(&self, provider: &str) -> Option<&ProviderRoute> {
        self.routes.get(provider)
    }

    /// Every provider route, ordered by key.
    pub fn routes(&self) -> impl Iterator<Item = &ProviderRoute> {
        self.routes.values()
    }

    /// Display metadata for every shipped route, ordered by key.
    #[must_use]
    pub fn providers(&self) -> Vec<ProviderInfo> {
        self.routes
            .values()
            .map(|route| ProviderInfo {
                id: route.id.clone(),
                name: route.name.clone(),
            })
            .collect()
    }

    /// Advertised models of one route, in selector order.
    ///
    /// # Errors
    ///
    /// Fails with `NO_ADAPTER` when the route is not part of this catalog.
    pub fn models(&self, provider: &str) -> Result<Vec<ModelInfo>, CatalogError> {
        let route = self.route_or_error(provider)?;
        Ok(route
            .models
            .iter()
            .map(|model| ModelInfo {
                provider: provider.to_owned(),
                id: model.id.clone(),
                name: model.name.clone().unwrap_or_else(|| model.id.clone()),
                description: model.description.clone(),
                input_modalities: Some(model.input_modalities.clone()),
                badge: model.badge.clone(),
            })
            .collect())
    }

    /// Resolve every metadata fact of one exact route.
    ///
    /// A model the route does not catalogue is still serviceable: the oracle
    /// treats it as text-only and applies the route's own context window, token
    /// cap, and reasoning policy rather than rejecting the request.
    ///
    /// # Errors
    ///
    /// Fails with `NO_ADAPTER` when the route is not part of this catalog.
    pub fn resolve_model_info(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<ResolvedModelInfo, CatalogError> {
        let route = self.route_or_error(provider)?;
        let configured = route.models.iter().find(|entry| entry.id == model);
        let context_window = configured
            .and_then(|entry| entry.context_window)
            .unwrap_or(route.default_context_window);
        let default_max_tokens = configured
            .and_then(|entry| entry.max_tokens)
            .unwrap_or(route.max_tokens);
        let reasoning = configured
            .and_then(|entry| entry.reasoning.clone())
            .unwrap_or_else(|| route_reasoning(route));
        let (name, description, input_modalities, system_prompt_update, tool_update) =
            match configured {
                Some(entry) => (
                    entry.name.clone().unwrap_or_else(|| entry.id.clone()),
                    entry.description.clone(),
                    Some(entry.input_modalities.clone()),
                    entry.system_prompt_update,
                    entry.tool_update,
                ),
                // An uncatalogued endpoint is safely treated as text-only.
                None => (
                    model.to_owned(),
                    None,
                    Some(vec![ModelModality::Text]),
                    None,
                    None,
                ),
            };
        Ok(ResolvedModelInfo {
            provider: provider.to_owned(),
            id: model.to_owned(),
            name,
            description,
            input_modalities,
            // Exact-route resolution omits the discovery-only badge; no model
            // request or Session event carries it.
            badge: None,
            context: Some(ModelContext { context_window }),
            default_max_tokens: Some(default_max_tokens),
            reasoning: Some(reasoning),
            system_prompt_update,
            tool_update,
        })
    }

    /// The context window of one route, if this catalog describes the route.
    ///
    /// This is the compaction seam: an uncatalogued model still answers with
    /// the route's declared default capacity.
    #[must_use]
    pub fn context_window(&self, provider: &str, model: &str) -> Option<u64> {
        let route = self.routes.get(provider)?;
        Some(
            route
                .models
                .iter()
                .find(|entry| entry.id == model)
                .and_then(|entry| entry.context_window)
                .unwrap_or(route.default_context_window),
        )
    }

    /// The per-request output cap of one route, if this catalog describes it.
    #[must_use]
    pub fn default_max_tokens(&self, provider: &str, model: &str) -> Option<u64> {
        let route = self.routes.get(provider)?;
        Some(
            route
                .models
                .iter()
                .find(|entry| entry.id == model)
                .and_then(|entry| entry.max_tokens)
                .unwrap_or(route.max_tokens),
        )
    }

    /// Whether a route advertises the exact model in its catalog.
    #[must_use]
    pub fn model_available(&self, provider: &str, model: &str) -> bool {
        self.routes
            .get(provider)
            .is_some_and(|route| route.models.iter().any(|entry| entry.id == model))
    }

    /// Build the browser catalog for every route this catalog ships.
    #[must_use]
    pub fn view(&self) -> ModelCatalogView {
        let providers: Vec<&str> = self.routes.keys().map(String::as_str).collect();
        self.view_for(&providers)
    }

    /// Build the browser catalog for the routes the deployment mounted.
    ///
    /// A route with no available model is omitted from `groups` and from
    /// `routableProviders`, exactly as the oracle filters empty groups; a route
    /// this catalog does not describe becomes one isolated failure.
    #[must_use]
    pub fn view_for(&self, providers: &[&str]) -> ModelCatalogView {
        let mut groups = Vec::new();
        let mut failures = Vec::new();
        for provider in providers {
            match self.route(provider) {
                None => failures.push(ModelCatalogFailure {
                    id: (*provider).to_owned(),
                    name: (*provider).to_owned(),
                    message: CatalogError::NoRoute {
                        provider: (*provider).to_owned(),
                    }
                    .message(),
                }),
                Some(route) => match self.models(provider) {
                    Ok(models) if models.is_empty() => {}
                    Ok(models) => groups.push(ModelCatalogGroup {
                        id: route.id.clone(),
                        name: route.name.clone(),
                        models,
                    }),
                    Err(error) => failures.push(ModelCatalogFailure::from_error(
                        route.id.clone(),
                        route.name.clone(),
                        &error,
                    )),
                },
            }
        }
        ModelCatalogView {
            default: self.default_selection.clone(),
            routable_providers: groups.iter().map(|group| group.id.clone()).collect(),
            groups,
            failures,
        }
    }

    fn route_or_error(&self, provider: &str) -> Result<&ProviderRoute, CatalogError> {
        self.routes
            .get(provider)
            .ok_or_else(|| CatalogError::NoRoute {
                provider: provider.to_owned(),
            })
    }
}

/// Validate one route and every entry it declares.
///
/// The entry messages are the oracle's `resolveModels` refusals in
/// `llm-deepseek/src/config.ts`, verbatim. Route-level messages are port-only
/// because the oracle models routes in configuration rather than in a catalog
/// document.
fn validate_route(route: &ProviderRoute) -> Result<(), CatalogError> {
    if route.id.trim().is_empty() {
        return Err(CatalogError::invalid(
            "model-catalog: provider route ids must be non-empty",
        ));
    }
    if route.name.trim().is_empty() {
        return Err(CatalogError::invalid(format!(
            "model-catalog: provider route \"{}\" has an empty name",
            route.id
        )));
    }
    if route.default_context_window == 0 {
        return Err(CatalogError::invalid(format!(
            "model-catalog: provider route \"{}\" defaultContextWindow must be a positive integer",
            route.id
        )));
    }
    if route.max_tokens == 0 {
        return Err(CatalogError::invalid(format!(
            "model-catalog: provider route \"{}\" maxTokens must be a positive integer",
            route.id
        )));
    }
    let mut seen = BTreeSet::new();
    for model in &route.models {
        validate_model(&route.id, model)?;
        if !seen.insert(model.id.clone()) {
            return Err(CatalogError::invalid(format!(
                "llm-deepseek: duplicate catalog model \"{}\"",
                model.id
            )));
        }
    }
    Ok(())
}

fn validate_model(provider: &str, model: &CatalogModel) -> Result<(), CatalogError> {
    if model.id.is_empty() {
        return Err(CatalogError::invalid(
            "llm-deepseek: catalog model ids must be non-empty",
        ));
    }
    if model.name.as_deref().is_some_and(str::is_empty) {
        return Err(CatalogError::invalid(format!(
            "llm-deepseek: catalog model \"{}\" has an empty name",
            model.id
        )));
    }
    if model.context_window == Some(0) {
        return Err(CatalogError::invalid(format!(
            "llm-deepseek: catalog model \"{}\" contextWindow must be a positive integer",
            model.id
        )));
    }
    if model.max_tokens == Some(0) {
        return Err(CatalogError::invalid(format!(
            "llm-deepseek: catalog model \"{}\" maxTokens must be a positive integer",
            model.id
        )));
    }
    if model.input_modalities.is_empty() {
        return Err(CatalogError::invalid(format!(
            "llm-deepseek: catalog model \"{}\" inputModalities must not be empty",
            model.id
        )));
    }
    let mut seen = BTreeSet::new();
    for modality in &model.input_modalities {
        if !seen.insert(*modality) {
            return Err(CatalogError::invalid(format!(
                "llm-deepseek: catalog model \"{}\" inputModalities must not contain duplicates",
                model.id
            )));
        }
    }
    if let Some(reasoning) = &model.reasoning {
        validate_reasoning(reasoning, provider, &model.id)?;
    }
    if let Some(badge) = &model.badge {
        validate_badge(badge, &model.id)?;
    }
    Ok(())
}

fn validate_reasoning(
    reasoning: &ModelReasoningInfo,
    provider: &str,
    model: &str,
) -> Result<(), CatalogError> {
    if reasoning.efforts.is_empty() {
        return Err(CatalogError::invalid(format!(
            "adapter returned invalid reasoning metadata for provider \"{provider}\" model \"{model}\""
        )));
    }
    let mut seen = BTreeSet::new();
    for effort in &reasoning.efforts {
        if effort.id.is_empty() || effort.name.is_empty() || !seen.insert(effort.id.clone()) {
            return Err(CatalogError::invalid(format!(
                "adapter returned invalid or duplicate reasoning effort metadata for provider \"{provider}\" model \"{model}\""
            )));
        }
    }
    if let Some(default) = &reasoning.default_effort
        && !seen.contains(default)
    {
        return Err(CatalogError::invalid(format!(
            "adapter returned an unknown default reasoning effort for provider \"{provider}\" model \"{model}\""
        )));
    }
    Ok(())
}

fn validate_badge(badge: &ModelBadge, model: &str) -> Result<(), CatalogError> {
    match &badge.text {
        LocalizedText::Literal(text) if text.is_empty() => Err(CatalogError::invalid(format!(
            "model-catalog: catalog model \"{model}\" badge text must be non-empty"
        ))),
        LocalizedText::Localized(texts) => {
            if !texts.contains_key("en") || texts.get("en").is_some_and(String::is_empty) {
                return Err(CatalogError::invalid(format!(
                    "model-catalog: catalog model \"{model}\" badge text requires an English entry"
                )));
            }
            if texts.values().any(String::is_empty) {
                return Err(CatalogError::invalid(format!(
                    "model-catalog: catalog model \"{model}\" badge translations must be non-empty"
                )));
            }
            Ok(())
        }
        LocalizedText::Literal(_) => Ok(()),
    }
}

/// The selectable effort ids of the shipped DeepSeek routes, in escalation
/// order.
#[must_use]
pub fn reasoning_effort_ids() -> Vec<&'static str> {
    REASONING_EFFORTS.iter().map(|(id, _, _)| *id).collect()
}

impl ReasoningEffortLevel {
    /// Every level id, in escalation order.
    #[must_use]
    pub const fn ids() -> [&'static str; 4] {
        ["off", "low", "high", "max"]
    }
}
