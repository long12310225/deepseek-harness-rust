//! Model catalog, provider routes, default selection, and exact-route model
//! metadata for the shipped DeepSeek and OpenAI-compatible routes.
//!
//! Ported from the pinned oracle's `packages/llm/llm` (`LlmModelInfo`,
//! `LlmResolvedModelInfo`, `resolveModelInfo` normalization, `NO_ADAPTER`),
//! `packages/llm/llm-deepseek` (`DEFAULT_MODELS`, `modelInfo`,
//! `resolveModels` validation), `packages/llm/llm-pi-ai` (route catalog
//! resolution and thinking levels), `packages/core/agent-default-model` (the
//! composition default), and `packages/api/session-controller` (`buildModelCatalog`
//! and the `ModelCatalog` Remote result).
//!
//! ## What a deployment gets
//!
//! - [`catalog::ModelCatalog::shipped`] — the base bundle's default selection
//!   (`deepseek-official` / `deepseek-flash`) and the DeepSeek routes with the
//!   oracle's entry metadata: context window, output cap, modalities, reasoning
//!   efforts, and mid-conversation update capabilities.
//! - [`catalog::ModelCatalog::from_json`] — a JSON extension source
//!   ([`catalog::CATALOG_PATH_ENV`]) that adds or replaces routes so a
//!   deployment can describe OpenAI, Anthropic, or self-hosted endpoints the
//!   oracle would have received from the installed pi-ai catalog.
//! - [`catalog::ModelCatalog::resolve_model_info`] — the exact-route lookup,
//!   including the oracle's treatment of an uncatalogued model as a text-only
//!   route model with the route's own capacities.
//! - [`catalog::ModelCatalog::context_window`] — the context-window seam the
//!   compaction hook consumes, instead of a hardcoded tunable.
//! - [`catalog::ModelCatalog::view`] / [`view_for`](catalog::ModelCatalog::view_for)
//!   — the `session/modelCatalog` wire result with `default`,
//!   `routableProviders`, `groups`, and `failures`.
//!
//! ## Port-only decisions
//!
//! 1. **Catalog ownership.** The oracle keeps the catalog inside each adapter
//!    plugin and projects it through the live `llm` registry. This crate is the
//!    catalog seam itself; adapters and the Web host read it, and it does not
//!    perform provider I/O.
//! 2. **No pricing.** The oracle has no catalog price field: pi-ai cost
//!    metadata is never read (`replay.ts` zeroes it and no consumer reports
//!    spend). A price here would be an invented fact, so none is modeled.
//! 3. **JSON source.** The oracle's extended metadata comes from installed
//!    pi-ai packages and Cordis configuration. The port reads the same entry
//!    fields from one versioned JSON document; the validation messages for
//!    model entries are the oracle's `resolveModels` texts verbatim.
//! 4. **Failure isolation.** A requested route this catalog does not describe
//!    becomes one `failures` entry rather than failing the whole view, exactly
//!    as the oracle isolates a provider whose catalog lookup throws.

#![forbid(unsafe_code)]

pub mod catalog;
pub mod error;
pub mod types;

pub use catalog::{
    CATALOG_PATH_ENV, CatalogExtension, DEEPSEEK_ACCOUNT_PROVIDER, DEEPSEEK_COMPATIBLE_PROVIDER,
    DEEPSEEK_OFFICIAL_PROVIDER, DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_TOKENS, DEFAULT_MODEL,
    ModelCatalog, OFFICIAL_CONTEXT_WINDOW, SOURCE_VERSION, default_models, reasoning_effort_ids,
};
pub use error::{CatalogError, codes};
pub use types::{
    CatalogModel, LocalizedText, ModelBadge, ModelBadgeTone, ModelCatalogFailure,
    ModelCatalogGroup, ModelCatalogView, ModelContext, ModelInfo, ModelModality,
    ModelReasoningInfo, ModelSelection, ProviderInfo, ProviderRoute, ReasoningEffortInfo,
    ReasoningEffortLevel, ResolvedModelInfo, SystemPromptUpdate, ThinkingPolicy, ToolUpdate,
};
