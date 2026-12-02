//! The model-driven compaction backend: trigger policy, retries, and the
//! transaction wiring around the summarizer.
//!
//! The oracle installs this policy through agent-loop listeners
//! (`agent/pre-step` and `agent/request-error`). This port exposes the same
//! policy as explicit operations; registering the listeners belongs to the
//! agent-loop crate.

use crate::PruneConfig;
use crate::config::{
    BasicCompactionConfig, ResolvedConfig, ResolvedTargetPolicy, resolve_compact_spec,
    resolve_config, resolve_target_policy,
};
use crate::error::CompactionError;
use crate::image_offload::{IMAGE_OFFLOAD_REQUIRED_CODE, offload_oldest_images};
use crate::measure::{Measurement, measure};
use crate::pairing::select_compactable_range;
use crate::prune_session;
use crate::region::{
    BracketOwner, CompactionResult, CompactionTransactionOptions, RegionDependencies, Stability,
    assert_no_active_compaction, compact_surface_region,
};
use crate::summarizer::{
    SummarizationInput, SummaryConfig, SummaryResult, SummaryRoute, summarize_with_llm,
};
use crate::surface::{answered_route, routed_request};
use async_trait::async_trait;
use dsh_llm::LlmAdapter;
use dsh_session::SessionStore;
use dsh_types::{SessionId, SessionSeq};
use tokio_util::sync::CancellationToken;

/// Why automatic policy is asking a backend to consider compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionTrigger {
    /// Normal step-boundary token pressure.
    Pressure,
    /// Provider-confirmed context overflow.
    ContextOverflow,
}

/// Adapter-owned capacity for one routed model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelCapacity {
    /// Adapter-declared full context window.
    pub context_window: u64,
    /// Adapter's per-request default output cap.
    pub default_max_tokens: Option<u64>,
}

/// Live fallback routing options for a conversation without a durable route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentOptions {
    /// Fallback provider route.
    pub provider: Option<String>,
    /// Fallback model id.
    pub model: Option<String>,
}

/// A complete route pair, or no route.
fn complete_route(provider: Option<&str>, model: Option<&str>) -> Option<(String, String)> {
    match (provider, model) {
        (Some(provider), Some(model)) if !provider.is_empty() && !model.is_empty() => {
            Some((provider.to_owned(), model.to_owned()))
        }
        _ => None,
    }
}

/// Resolve the route that summarizes and selects the policy override.
///
/// The route that last answered already accepted this history; the latest
/// header may name a route whose only request overflowed.
#[must_use]
pub fn conversation_route(
    store: &SessionStore,
    options: &AgentOptions,
) -> Option<(String, String)> {
    answered_route(store)
        .or_else(|| {
            routed_request(store)
                .and_then(|header| complete_route(Some(&header.provider), Some(&header.model)))
        })
        .or_else(|| complete_route(options.provider.as_deref(), options.model.as_deref()))
}

/// The model-driven compaction backend.
pub struct BasicCompactionEngine<'a> {
    adapter: &'a dyn LlmAdapter,
    config: ResolvedConfig,
    pruner: Option<PruneConfig>,
}

impl<'a> BasicCompactionEngine<'a> {
    /// Resolve and validate one engine configuration.
    pub fn new(
        adapter: &'a dyn LlmAdapter,
        config: &BasicCompactionConfig,
    ) -> Result<Self, CompactionError> {
        Ok(Self {
            adapter,
            config: resolve_config(config)?,
            pruner: None,
        })
    }

    /// Mount the optional model-free tool-result pruner.
    #[must_use]
    pub fn with_pruner(mut self, pruner: PruneConfig) -> Self {
        self.pruner = Some(pruner);
        self
    }

    /// Resolved configuration.
    #[must_use]
    pub fn config(&self) -> &ResolvedConfig {
        &self.config
    }

    /// Consider automatic compaction for one explicit trigger.
    ///
    /// Pressure policy measures the latest durable routed request. Context
    /// overflow may force one useful balanced reduction below that threshold.
    pub async fn compact_if_needed(
        &self,
        store: &mut SessionStore,
        trigger: CompactionTrigger,
        capacity: ModelCapacity,
        options: &AgentOptions,
        signal: Option<&CancellationToken>,
    ) -> Result<Option<CompactionResult>, CompactionError> {
        match trigger {
            CompactionTrigger::Pressure => {
                self.compact_pressure(store, capacity, options, signal)
                    .await
            }
            CompactionTrigger::ContextOverflow => {
                if let Some(pruner) = self.pruner {
                    prune_session(store, pruner).map_err(CompactionError::invalid)?;
                }
                let measurement = measure(store, None)?;
                let Some((start, end)) = select_compactable_range(store, &measurement, 0)? else {
                    return Ok(None);
                };
                self.compact_region_with(
                    store,
                    start,
                    end,
                    options,
                    signal,
                    BracketSpec {
                        owner: BracketOwner::CurrentTurn,
                        stability: Stability::WholeSurface,
                        source_command_id: None,
                    },
                )
                .await
                .map(Some)
            }
        }
    }

    /// Compact one inclusive positional span from the current turn's surface.
    pub async fn compact_region(
        &self,
        store: &mut SessionStore,
        start: SessionSeq,
        end: SessionSeq,
        options: &AgentOptions,
        signal: Option<&CancellationToken>,
    ) -> Result<CompactionResult, CompactionError> {
        self.compact_region_with(
            store,
            start,
            end,
            options,
            signal,
            BracketSpec {
                owner: BracketOwner::CurrentTurn,
                stability: Stability::WholeSurface,
                source_command_id: None,
            },
        )
        .await
    }

    /// Force one useful standalone compaction between turns.
    pub async fn compact_now(
        &self,
        store: &mut SessionStore,
        options: &AgentOptions,
        source_command_id: Option<String>,
        signal: Option<&CancellationToken>,
    ) -> Result<Option<CompactionResult>, CompactionError> {
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(CompactionError::cancelled(
                "manual compaction was cancelled",
            ));
        }
        let measurement = measure(store, None)?;
        let Some((start, end)) = select_compactable_range(store, &measurement, 0)? else {
            return Ok(None);
        };
        self.compact_region_with(
            store,
            start,
            end,
            options,
            signal,
            BracketSpec {
                owner: BracketOwner::Standalone,
                stability: Stability::SelectedSpan,
                source_command_id,
            },
        )
        .await
        .map(Some)
    }

    /// Price the routed header and compact until pressure is below threshold.
    async fn compact_pressure(
        &self,
        store: &mut SessionStore,
        capacity: ModelCapacity,
        options: &AgentOptions,
        signal: Option<&CancellationToken>,
    ) -> Result<Option<CompactionResult>, CompactionError> {
        let Some(header) = routed_request(store) else {
            return Ok(None);
        };
        if !header.has_complete_route() {
            return Ok(None);
        }
        let policy = resolve_target_policy(&self.config, &header.provider, &header.model);
        let mut measurement = measure(store, Some(&header))?;
        assert_no_active_compaction(store, "automatic pressure compaction")?;
        let reserved = header
            .max_tokens
            .or(capacity.default_max_tokens)
            .unwrap_or(0);
        let spec = resolve_compact_spec(&policy, capacity.context_window, reserved)?;
        if measurement.total_tokens < spec.threshold_tokens {
            return Ok(None);
        }

        // Once pressure qualifies, land the model-free pass before choosing a
        // summary range, then remeasure through the same fold.
        if let Some(pruner) = self.pruner {
            prune_session(store, pruner).map_err(CompactionError::invalid)?;
            measurement = measure(store, Some(&header))?;
        }
        if measurement.total_tokens < spec.threshold_tokens {
            return Ok(None);
        }

        let mut result: Option<CompactionResult> = None;
        for _ in 0..=spec.compaction_retries {
            let Some((start, end)) =
                select_compactable_range(store, &measurement, spec.retain_tokens)?
            else {
                if result.is_none() {
                    return Ok(None);
                }
                return Err(CompactionError::summary(format!(
                    "no safe compaction range can reduce context below threshold ({} estimated \
                     tokens >= threshold {})",
                    measurement.total_tokens, spec.threshold_tokens
                )));
            };
            result = Some(
                self.compact_region_with(
                    store,
                    start,
                    end,
                    options,
                    signal,
                    BracketSpec {
                        owner: BracketOwner::CurrentTurn,
                        stability: Stability::WholeSurface,
                        source_command_id: None,
                    },
                )
                .await?,
            );
            measurement = measure(store, Some(&header))?;
            if measurement.total_tokens < spec.threshold_tokens {
                return Ok(result);
            }
        }
        Err(CompactionError::summary(format!(
            "compaction still above threshold after {} compaction attempts ({} estimated tokens \
             >= threshold {})",
            spec.compaction_retries + 1,
            measurement.total_tokens,
            spec.threshold_tokens
        )))
    }

    async fn compact_region_with(
        &self,
        store: &mut SessionStore,
        start: SessionSeq,
        end: SessionSeq,
        options: &AgentOptions,
        signal: Option<&CancellationToken>,
        bracket: BracketSpec,
    ) -> Result<CompactionResult, CompactionError> {
        let conversation = conversation_route(store, options);
        let policy = self.policy_for_route(conversation.as_ref());
        let summary_config = SummaryConfig {
            summarization_provider: policy.summarization_provider.clone(),
            summarization_model: policy.summarization_model.clone(),
            max_tokens: policy.max_tokens,
        };
        let route = conversation.map(|(provider, model)| SummaryRoute { provider, model });
        let session_id = store.artifact().header.id.clone();
        let mut dependencies = EngineDeps {
            adapter: self.adapter,
            summary_config,
            route,
            session_id,
        };
        let mut transaction = match bracket.owner {
            BracketOwner::CurrentTurn => CompactionTransactionOptions::automatic(bracket.stability),
            BracketOwner::Standalone => {
                CompactionTransactionOptions::manual(bracket.source_command_id)
            }
        };
        compact_surface_region(
            &mut dependencies,
            store,
            start,
            end,
            &mut transaction,
            signal,
        )
        .await
    }

    fn policy_for_route(&self, route: Option<&(String, String)>) -> ResolvedTargetPolicy {
        match route {
            Some((provider, model)) => resolve_target_policy(&self.config, provider, model),
            None => resolve_target_policy(&self.config, "", ""),
        }
    }
}

struct BracketSpec {
    owner: BracketOwner,
    stability: Stability,
    source_command_id: Option<String>,
}

/// Per-call dependencies handed to the transaction.
struct EngineDeps<'a> {
    adapter: &'a dyn LlmAdapter,
    summary_config: SummaryConfig,
    route: Option<SummaryRoute>,
    session_id: SessionId,
}

#[async_trait]
impl RegionDependencies for EngineDeps<'_> {
    fn measure(&self, store: &SessionStore) -> Result<Measurement, CompactionError> {
        measure(store, None)
    }

    async fn summarize(
        &self,
        input: &SummarizationInput,
        signal: Option<&CancellationToken>,
    ) -> Result<SummaryResult, CompactionError> {
        summarize_with_llm(
            self.adapter,
            &self.summary_config,
            input,
            self.route.as_ref(),
            self.session_id.clone(),
            signal,
        )
        .await
    }

    fn recover(
        &mut self,
        error: &CompactionError,
        store: &mut SessionStore,
        source_event_seqs: &[u64],
        signal: Option<&CancellationToken>,
    ) -> bool {
        if error.code() != IMAGE_OFFLOAD_REQUIRED_CODE {
            return false;
        }
        let Some(count) = error.offload_images() else {
            return false;
        };
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return false;
        }
        let seqs: Vec<SessionSeq> = source_event_seqs
            .iter()
            .map(|seq| SessionSeq::new(*seq))
            .collect();
        matches!(offload_oldest_images(store, &seqs, count), Ok(true))
    }

    fn estimate_framed_message(&self, content: &[serde_json::Value]) -> u64 {
        crate::region::estimate_framed_message(content)
    }
}
