//! The live turn runner: one real agent turn per accepted `session/prompt`.
//!
//! The browser fixture asserts that a chat turn streams a model reply, so the
//! host must actually call a model rather than only append the user message the
//! way a directory-backed Session source does. The runner composes the same
//! pieces the headless app composes - the Messages adapter, the agent loop, and
//! the agent's own Session handle - and publishes every event the loop appends
//! on the host's event hub, which is what `session/follow` delivers.

use std::sync::Arc;

use dsh_llm::LlmAdapter;
use dsh_llm_deepseek::{DeepSeekAdapter, DeepSeekConfig, DshExtensions};
use dsh_session::SessionHandle;
use dsh_system_prompt::SystemPromptBuilder;
use dsh_web::EventHub;
use serde_json::Value;

use crate::args::Args;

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
    pub fn attach_hub(&self, hub: Arc<EventHub>) {
        let _ = self.hub.set(hub);
    }

    /// Run one turn for `handle` in the background, publishing as it appends.
    ///
    /// `cursor` is the next sequence number the browser has not seen, so the
    /// first published event is the user message this turn appends.
    pub fn spawn_turn(&self, handle: SessionHandle, cursor: u64, input: Vec<Value>, source: Value) {
        let adapter = Arc::clone(&self.adapter);
        let provider = self.provider.clone();
        let model = self.model.clone();
        let system = Some(self.system.clone());
        let hub = self.hub.get().cloned();
        tokio::spawn(dsh_host::run_turn(dsh_host::runner::TurnContext {
            adapter,
            provider,
            model,
            system,
            registry: Arc::new(dsh_tools::ToolRegistry::new()),
            pipeline: Arc::new(dsh_tools::ToolPipeline::default()),
            working_dir: std::env::current_dir().unwrap_or_default(),
            handle,
            cursor,
            input,
            source,
            cancel: tokio_util::sync::CancellationToken::new(),
            hub,
            manager: None,
        }));
    }
}

impl dsh_host::TurnRunner for TurnRunner {
    fn attach(&self, hub: Arc<EventHub>) {
        self.attach_hub(hub);
    }

    fn spawn(&self, handle: SessionHandle, cursor: u64, input: Vec<Value>, source: Value) {
        self.spawn_turn(handle, cursor, input, source);
    }
}
