//! The live turn runner: one real agent turn per accepted `session/prompt`.
//!
//! The browser fixture asserts that a chat turn streams a model reply, so the
//! host must actually call a model rather than only append the user message the
//! way a directory-backed Session source does. The runner composes the same
//! pieces the headless app composes - the Messages adapter, the agent loop, and
//! the agent's own Session handle - and publishes every event the loop appends
//! on the host's event hub, which is what `session/follow` delivers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{AgentLoop, LoopConfig};
use dsh_llm::LlmAdapter;
use dsh_llm_deepseek::{DeepSeekAdapter, DeepSeekConfig, DshExtensions};
use dsh_session::SessionHandle;
use dsh_system_prompt::SystemPromptBuilder;
use dsh_tools::{ToolPipeline, ToolRegistry};
use dsh_web::{EventHub, SessionEventNotice};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::args::Args;

/// How often the runner drains newly appended events while a turn runs.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(20);

/// One configured turn executor.
pub struct TurnRunner {
    adapter: Arc<dyn LlmAdapter>,
    provider: String,
    model: String,
    system: String,
    hub: std::sync::OnceLock<Arc<EventHub>>,
}

impl std::fmt::Debug for TurnRunner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TurnRunner")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl TurnRunner {
    /// Build the runner for one invocation, or `None` when turns are disabled.
    ///
    /// # Errors
    ///
    /// Returns the diagnostic for a missing model endpoint.
    pub fn new(args: &Args) -> Result<Option<Self>, String> {
        let Some(base_url) = &args.llm_base_url else {
            return Ok(None);
        };
        let config = DeepSeekConfig {
            base_url: base_url.clone(),
            api_key: args.api_key.clone(),
            max_tokens: 4_096,
            thinking: false,
            effort: None,
            product: "deepseek-harness-rust/0.1.0".to_owned(),
            user_id: None,
            extensions: DshExtensions::default(),
        };
        let adapter: Arc<dyn LlmAdapter> = Arc::new(DeepSeekAdapter::new(config));
        let cwd = std::env::current_dir().unwrap_or_default();
        let system = SystemPromptBuilder::new()
            .persona(&args.model)
            .environment(&cwd.to_string_lossy())
            .render();
        Ok(Some(Self {
            adapter,
            provider: args.provider.clone(),
            model: args.model.clone(),
            system,
            hub: std::sync::OnceLock::new(),
        }))
    }

    /// Publish later appended events onto the host's hub.
    pub fn attach(&self, hub: Arc<EventHub>) {
        let _ = self.hub.set(hub);
    }

    /// Run one turn for `handle` in the background, publishing as it appends.
    ///
    /// `cursor` is the next sequence number the browser has not seen, so the
    /// first published event is the user message this turn appends.
    pub fn spawn(&self, handle: SessionHandle, cursor: u64, input: Vec<Value>, source: Value) {
        let adapter = Arc::clone(&self.adapter);
        let provider = self.provider.clone();
        let model = self.model.clone();
        let system = Some(self.system.clone());
        let hub = self.hub.get().cloned();
        tokio::spawn(async move {
            let mut config = LoopConfig::new(provider, model);
            config.system = system;
            let registry = ToolRegistry::new();
            let pipeline = ToolPipeline::default();
            let agent_loop = AgentLoop::new(adapter.as_ref(), &registry, &pipeline, config);
            let agent_id = AgentId::new(format!("agent-{}", handle.header().id));
            let mut agent = Agent::new(agent_id, handle.clone());
            let done = Arc::new(AtomicBool::new(false));
            let publisher =
                tokio::spawn(publish_loop(handle.clone(), hub, cursor, Arc::clone(&done)));
            let result = agent_loop
                .run_turn(&mut agent, input, source, CancellationToken::new())
                .await;
            done.store(true, Ordering::SeqCst);
            let _ = publisher.await;
            if let Err(error) = result {
                eprintln!("dsh-e2e-host: turn failed: {error}");
            }
        });
    }
}

/// Drain the handle's log into the hub until the turn settles.
async fn publish_loop(
    handle: SessionHandle,
    hub: Option<Arc<EventHub>>,
    cursor: u64,
    done: Arc<AtomicBool>,
) {
    let mut next = cursor;
    loop {
        let snapshot = handle.snapshot();
        for event in &snapshot.events {
            if event.seq.get() < next {
                continue;
            }
            next = event.seq.get().saturating_add(1);
            if let Some(hub) = &hub {
                hub.publish(SessionEventNotice {
                    session_id: snapshot.header.id.to_string(),
                    event: event.clone(),
                });
            }
        }
        if done.load(Ordering::SeqCst) {
            // The snapshot above already covered the last append.
            return;
        }
        tokio::time::sleep(PUBLISH_INTERVAL).await;
    }
}

/// Next sequence number a reader has not observed yet.
#[must_use]
pub fn cursor_of(handle: &SessionHandle) -> u64 {
    handle.next_seq().get()
}
