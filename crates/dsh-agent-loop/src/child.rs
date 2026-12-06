//! Owned loop dependencies for callers that drive their own agents.
//!
//! [`AgentLoop`] borrows its adapter, tool registry, and pipeline for the
//! duration of one turn, which forces every caller to outlive that borrow.
//! A subagent manager instead owns a process-lifetime dependency set and runs
//! one turn per child, often from a spawned task, so it needs the same
//! behavior behind an owned handle. This module adds that handle without
//! changing the existing loop.
//!
//! A manager that is itself reachable as a tool closes a cycle: its
//! dependencies need the registry, and the registry needs the manager. A
//! [`ToolRegistrySlot`] breaks it by publishing the finished registry after
//! composition.

use crate::{AgentLoop, LoopConfig, LoopError, TurnOutcome};
use dsh_agent::Agent;
use dsh_llm::LlmAdapter;
use dsh_tools::{ToolPipeline, ToolRegistry};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tokio_util::sync::CancellationToken;

/// A registry handle published once, after its last tool is registered.
///
/// A manager owns its [`LoopDependencies`] from construction, while the tools
/// that talk to that manager must be registered in the same registry the
/// manager's children will run over. That is a cycle when the registry is an
/// `Arc<ToolRegistry>` fixed at construction. The host therefore builds the loop
/// dependencies against an empty slot, registers the manager's tools into the
/// registry, and publishes the finished registry through
/// [`ToolRegistrySlot::publish`] before any turn runs.
///
/// Publishing is one-shot, so a registry can never change underneath a running
/// turn: readers get the same immutable `Arc` for the life of the process.
#[derive(Clone, Debug, Default)]
pub struct ToolRegistrySlot {
    inner: Arc<OnceLock<Arc<ToolRegistry>>>,
}

impl ToolRegistrySlot {
    /// Create an unpublished slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Publish the finished registry.
    ///
    /// Returns the registry back when one was already published, which is a
    /// host composition bug rather than a runtime condition.
    pub fn publish(&self, registry: Arc<ToolRegistry>) -> Result<(), Arc<ToolRegistry>> {
        self.inner.set(registry)
    }

    /// The published registry, when the host has finished composing it.
    #[must_use]
    pub fn get(&self) -> Option<Arc<ToolRegistry>> {
        self.inner.get().cloned()
    }
}

/// Where one dependency set resolves its tool registry.
#[derive(Clone)]
enum ToolSource {
    /// A registry fixed at construction.
    Fixed(Arc<ToolRegistry>),
    /// A registry the host publishes after composition.
    Slot(ToolRegistrySlot),
}

impl ToolSource {
    fn resolve(&self) -> Option<Arc<ToolRegistry>> {
        match self {
            Self::Fixed(tools) => Some(Arc::clone(tools)),
            Self::Slot(slot) => slot.get(),
        }
    }
}

/// Cloneable ownership of the adapter, tools, and policies one loop runs with.
///
/// Cloning shares the same registry and pipeline; a clone may run a turn on a
/// different [`Agent`] concurrently, which is how independent subagent
/// children execute in parallel.
#[derive(Clone)]
pub struct LoopDependencies {
    adapter: Arc<dyn LlmAdapter>,
    tools: ToolSource,
    pipeline: Arc<ToolPipeline>,
}

impl std::fmt::Debug for LoopDependencies {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoopDependencies")
            .field("provider", &self.adapter.provider())
            .field("tools", &self.tools.resolve().map(|tools| tools.names()))
            .finish()
    }
}

impl LoopDependencies {
    /// Build one owned dependency set over a finished registry.
    #[must_use]
    pub fn new(
        adapter: Arc<dyn LlmAdapter>,
        tools: Arc<ToolRegistry>,
        pipeline: Arc<ToolPipeline>,
    ) -> Self {
        Self {
            adapter,
            tools: ToolSource::Fixed(tools),
            pipeline,
        }
    }

    /// Build one owned dependency set over a registry published later.
    ///
    /// The host must publish the slot before the first turn; every later
    /// [`Self::run_turn`] fails with [`LoopError::ToolsUnavailable`] until it
    /// does.
    #[must_use]
    pub fn shared(
        adapter: Arc<dyn LlmAdapter>,
        tools: ToolRegistrySlot,
        pipeline: Arc<ToolPipeline>,
    ) -> Self {
        Self {
            adapter,
            tools: ToolSource::Slot(tools),
            pipeline,
        }
    }

    /// The shared adapter.
    #[must_use]
    pub fn adapter(&self) -> &Arc<dyn LlmAdapter> {
        &self.adapter
    }

    /// The shared tool registry, once the host has published it.
    #[must_use]
    pub fn tools(&self) -> Option<Arc<ToolRegistry>> {
        self.tools.resolve()
    }

    /// The shared tool pipeline.
    #[must_use]
    pub fn pipeline(&self) -> &Arc<ToolPipeline> {
        &self.pipeline
    }

    /// Run one complete user turn on `agent` with this dependency set.
    pub async fn run_turn(
        &self,
        agent: &mut Agent,
        config: LoopConfig,
        input: Vec<Value>,
        source: Value,
        signal: CancellationToken,
    ) -> Result<TurnOutcome, LoopError> {
        let tools = self.tools.resolve().ok_or(LoopError::ToolsUnavailable)?;
        AgentLoop::new(
            self.adapter.as_ref(),
            tools.as_ref(),
            self.pipeline.as_ref(),
            config,
        )
        .run_turn(agent, input, source, signal)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_agent::AgentId;
    use dsh_llm::{StreamChunk, pack_stream_records};
    use dsh_llm_replay::ReplayAdapter;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_types::{FinishReason, SessionId, TokenUsage};
    use serde_json::json;

    fn text_script(text: &str) -> Vec<StreamChunk> {
        vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: "text".to_owned(),
            },
            StreamChunk::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
            StreamChunk::BlockEnd {
                index: 0,
                block: json!({"type": "text", "text": text}),
            },
            StreamChunk::Usage {
                usage: TokenUsage::default(),
            },
            StreamChunk::Finish {
                reason: FinishReason::Stop,
                replay_state: None,
            },
        ]
    }

    fn agent(id: &str) -> Agent {
        Agent::new(
            AgentId::new(id),
            SessionStore::new(SessionHeader::new(SessionId::new(format!("{id}-s")), 1)),
        )
    }

    #[tokio::test]
    async fn runs_turns_on_owned_dependencies() {
        let adapter = Arc::new(ReplayAdapter::new("replay", text_script("child answer")));
        let deps = LoopDependencies::new(
            adapter,
            Arc::new(ToolRegistry::new()),
            Arc::new(ToolPipeline::default()),
        );
        let mut child = agent("child");
        let outcome = deps
            .run_turn(
                &mut child,
                LoopConfig::new("replay", "model"),
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "agent-message", "form": "relay", "senderSessionId": "lead"}),
                CancellationToken::new(),
            )
            .await
            .expect("child turn");
        assert_eq!(outcome.turn, 1);
        let events = child.session.snapshot().events;
        assert_eq!(
            events.first().expect("inbox").event_type,
            "agent/inbox/spliced"
        );
        let assistant = events
            .iter()
            .find(|event| event.event_type == "assistant/message")
            .expect("assistant");
        assert_eq!(
            assistant.data["message"]["content"][0]["text"],
            "child answer"
        );
        assert!(!pack_stream_records(&[]).iter().any(Value::is_null));
    }

    struct RepeatAdapter;

    #[async_trait::async_trait]
    impl LlmAdapter for RepeatAdapter {
        fn provider(&self) -> &str {
            "repeat"
        }

        async fn stream(
            &self,
            _options: dsh_llm::GenerateOptions,
        ) -> Result<
            dsh_llm::BoxStream<Result<StreamChunk, dsh_types::LlmFailure>>,
            dsh_types::LlmFailure,
        > {
            Ok(Box::pin(futures::stream::iter(
                text_script("ok").into_iter().map(Ok),
            )))
        }
    }

    #[tokio::test]
    async fn clone_runs_an_independent_child() {
        let deps = LoopDependencies::new(
            Arc::new(RepeatAdapter),
            Arc::new(ToolRegistry::new()),
            Arc::new(ToolPipeline::default()),
        );
        let cloned = deps.clone();
        let mut first = agent("a");
        let mut second = agent("b");
        cloned
            .run_turn(
                &mut second,
                LoopConfig::new("replay", "model"),
                vec![json!({"type": "text", "text": "one"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("second child turn");
        deps.run_turn(
            &mut first,
            LoopConfig::new("replay", "model"),
            vec![json!({"type": "text", "text": "two"})],
            json!({"kind": "user"}),
            CancellationToken::new(),
        )
        .await
        .expect("first child turn");
        assert_eq!(first.session.snapshot().events.len(), 10);
        assert_eq!(second.session.snapshot().events.len(), 10);
    }

    #[tokio::test]
    async fn a_shared_slot_runs_the_registry_published_after_composition() {
        let slot = ToolRegistrySlot::new();
        let deps = LoopDependencies::shared(
            Arc::new(RepeatAdapter),
            slot.clone(),
            Arc::new(ToolPipeline::default()),
        );
        let mut child = agent("child");
        let unpublished = deps
            .run_turn(
                &mut child,
                LoopConfig::new("replay", "model"),
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(unpublished, Err(LoopError::ToolsUnavailable)));

        let tools = ToolRegistry::new();
        tools
            .register(Arc::new(dsh_tools::TodoWriteTool::new()))
            .expect("register");
        let registry = Arc::new(tools);
        slot.publish(Arc::clone(&registry)).expect("publish");
        assert!(slot.publish(Arc::clone(&registry)).is_err());
        let cloned = deps.clone();
        cloned
            .run_turn(
                &mut child,
                LoopConfig::new("replay", "model"),
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("shared child turn");
        assert_eq!(
            deps.tools().expect("published").names(),
            vec!["todo_write".to_owned()]
        );
        assert_eq!(child.session.snapshot().events.len(), 10);
    }
}
