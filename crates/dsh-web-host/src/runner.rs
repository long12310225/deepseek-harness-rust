//! Product turn runner for the web host.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use dsh_web::EventHub;

struct MissingCredentialAdapter {
    provider: String,
    failure: dsh_types::LlmFailure,
}

#[async_trait]
impl dsh_llm::LlmAdapter for MissingCredentialAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn stream(
        &self,
        _options: dsh_llm::GenerateOptions,
    ) -> Result<
        dsh_llm::BoxStream<Result<dsh_llm::StreamChunk, dsh_types::LlmFailure>>,
        dsh_types::LlmFailure,
    > {
        Err(self.failure.clone())
    }
}

/// One in-process host lifetime.
/// A live turn runner for the desktop chat surface.
struct ProductTurnRunner {
    home: PathBuf,
    reference: String,
    provider: String,
    model: String,
    system: String,
    /// Model base URL, when a plugin such as billion-context rewrote it.
    base_url: Option<String>,
    bridge: Option<Arc<dsh_plugin_bridge::PluginBridge>>,
    sidecar_skills: Vec<Arc<dyn dsh_skill::SkillProvider>>,
    questions: Arc<dsh_host::BrowserQuestionChannel>,
    hub: std::sync::OnceLock<Arc<EventHub>>,
    cancellations: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>,
    >,
    active: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

struct ActiveTurnGuard {
    active: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    cancellations: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>,
    >,
    session: String,
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session);
        self.cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session);
    }
}

fn selected_model(handle: &dsh_session::SessionHandle) -> Option<(String, String)> {
    handle
        .snapshot()
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "model/selection")
        .and_then(|event| {
            let provider = event.data.get("provider")?.as_str()?.to_owned();
            let model = event.data.get("model")?.as_str()?.to_owned();
            (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
        })
}

/// The model the Models page saved for new Sessions.
///
/// A fresh Session has no `model/selection` event; the first turn has to use
/// the same default the selector displayed, or its `request/header` records a
/// route the catalog does not offer and the selector appears cleared.
fn stored_default_model(home: &std::path::Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(home.join("storages/model-default.json")).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    let provider = value.get("provider")?.as_str()?.to_owned();
    let model = value.get("model")?.as_str()?.to_owned();
    (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
}

impl ProductTurnRunner {
    fn spawn_inner(
        &self,
        handle: dsh_session::SessionHandle,
        cursor: u64,
        prompt: Option<(Vec<serde_json::Value>, serde_json::Value)>,
    ) {
        let session_key = handle.header().id.to_string();
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.contains(&session_key) {
                drop(active);
                if let Some((input, source)) = prompt {
                    let id = source
                        .get("rpcId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("queued")
                        .to_owned();
                    let message = serde_json::json!({
                        "role": "user",
                        "id": id,
                        "content": input,
                        "source": source,
                    });
                    if let Ok(mut inbox) = dsh_host::Inbox::from_handle(handle)
                        && let Err(error) = inbox.append(dsh_host::InboxTarget::NextTurn, message)
                    {
                        eprintln!("[host] inbox: {error}");
                    }
                }
                return;
            }
            active.insert(session_key.clone());
        }
        let home = self.home.clone();
        let reference = self.reference.clone();
        // The Session header owns the chosen workspace; the process cwd is only
        // a fallback for a Session created without one (CLI cases).
        let cwd = handle
            .header()
            .cwd
            .as_deref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let (provider, model, mut seed) =
            match selected_model(&handle).or_else(|| stored_default_model(&self.home)) {
                Some((provider, model)) => {
                    let seed = dsh_system_prompt::SystemPromptBuilder::new()
                        .persona(&model)
                        .environment(&cwd.to_string_lossy())
                        .render();
                    (provider, model, seed)
                }
                None => (
                    self.provider.clone(),
                    self.model.clone(),
                    self.system.clone(),
                ),
            };
        let bridge = self.bridge.clone();
        let base_url = self.base_url.clone();
        let skill_providers = self.sidecar_skills.clone();
        let questions = Arc::clone(&self.questions);
        let hub = self.hub.get().cloned();
        let session_id = handle.header().id.to_string();
        let cancel = tokio_util::sync::CancellationToken::new();
        self.cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.clone(), cancel.clone());
        let cancellations = std::sync::Arc::clone(&self.cancellations);
        let active = std::sync::Arc::clone(&self.active);
        tokio::spawn(async move {
            let _guard = ActiveTurnGuard {
                active,
                cancellations: std::sync::Arc::clone(&cancellations),
                session: session_id.clone(),
            };
            // Resolve the key per turn: the Models page can store a credential
            // after the host started, and the oracle uses it without a restart.
            let adapter: Arc<dyn dsh_llm::LlmAdapter> = match runner_adapter(
                &home,
                &reference,
                &provider,
                base_url.as_deref(),
                Some(&session_id),
                &model,
            ) {
                Ok(adapter) => adapter,
                Err(failure) => Arc::new(MissingCredentialAdapter {
                    provider: provider.clone(),
                    failure,
                }),
            };
            let permission = handle
                .latest_event_data("permission/preset")
                .and_then(|data| {
                    data.get("preset")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                });
            let permissions =
                match dsh_cli::permission::PermissionSetup::resolve(permission.as_deref(), None) {
                    Ok(permissions) => permissions,
                    Err(error) => {
                        eprintln!("[host] permissions: {error}");
                        return;
                    }
                };
            // Pin the first turn's selection so the picker's projection exists
            // before the user opens it.
            if permission.is_none()
                && let Err(error) = permissions.record(&handle)
            {
                eprintln!("[host] permissions: {error}");
            }
            let sandbox = match permissions.sandbox(&cwd, &[]) {
                Ok(sandbox) => sandbox,
                Err(error) => {
                    eprintln!("[host] sandbox: {error}");
                    return;
                }
            };
            let fs = match sandbox.filesystem(&cwd, &[]) {
                Ok(fs) => fs,
                Err(error) => {
                    eprintln!("[host] filesystem: {error}");
                    return;
                }
            };
            let shell_sandbox = dsh_cli::wiring::ShellSandbox::from_setup(
                &sandbox,
                Arc::clone(&permissions.approval),
            );
            let mut pipeline = permissions.pipeline;
            if let Err(error) = dsh_cli::spill::mount_from_env(&mut pipeline) {
                eprintln!("[host] spill: {error}");
            }
            let pipeline = Arc::new(pipeline);
            let skills_root = cwd.join(".kilo/skills");
            if let Some(bridge) = &bridge {
                let mut runtime_context = String::new();
                for _ in 0..10 {
                    if let Ok(capabilities) = bridge.agent_capabilities().await {
                        runtime_context = capabilities.runtime_context;
                    }
                    if !runtime_context.trim().is_empty() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
                if !runtime_context.trim().is_empty() {
                    seed.push_str("\n\n");
                    seed.push_str(&runtime_context);
                }
            }
            let selection = match dsh_cli::wiring::SurfaceSelection::from_env() {
                Ok(selection) => selection,
                Err(error) => {
                    eprintln!("[host] surface selection: {error}");
                    return;
                }
            };
            let surface = match dsh_cli::wiring::compose_selected(
                dsh_cli::wiring::SurfaceRequest {
                    adapter: Arc::clone(&adapter),
                    bridge,
                    bridge_owned: false,
                    pipeline: Arc::clone(&pipeline),
                    fs,
                    shell_sandbox,
                    jobs: Arc::new(dsh_jobs::JobRegistry::new()),
                    skills_root: &skills_root,
                    skill_providers: &skill_providers,
                    cwd: &cwd,
                    provider: &provider,
                    model: &model,
                    session: handle.clone(),
                    root_agent_id: format!("agent-{}", handle.header().id),
                    system: seed,
                },
                selection,
            )
            .await
            {
                Ok(surface) => surface,
                Err(error) => {
                    eprintln!("[host] tools: {error}");
                    return;
                }
            };
            surface
                .registry
                .remove(dsh_interaction::ASK_USER_QUESTION_TOOL);
            let question_channel: Arc<dyn dsh_interaction::QuestionChannel> = questions.clone();
            if let Err(error) = dsh_interaction::register_tools_with(
                surface.registry.as_ref(),
                Arc::new(dsh_interaction::QuestionService::with_channel(
                    question_channel,
                )),
                dsh_interaction::AskUserConfig {
                    mode: dsh_interaction::AskUserMode::Timed,
                    timeout: -1,
                },
            ) {
                eprintln!("[host] ask tool: {error}");
                return;
            }
            let is_prompt = prompt.is_some();
            let (input, source) = match prompt {
                Some((input, source)) => (input, source),
                None => (Vec::new(), serde_json::Value::Null),
            };
            let handle_for_turns = handle.clone();
            let mut first = true;
            loop {
                let context = dsh_host::runner::TurnContext {
                    adapter: Arc::clone(&adapter),
                    provider: provider.clone(),
                    model: model.clone(),
                    system: Some(surface.system.clone()),
                    registry: Arc::clone(&surface.registry),
                    pipeline: Arc::clone(&surface.pipeline),
                    working_dir: cwd.clone(),
                    handle: handle_for_turns.clone(),
                    cursor: if first {
                        cursor
                    } else {
                        dsh_host::cursor_of(&handle_for_turns)
                    },
                    input: if first { input.clone() } else { Vec::new() },
                    source: if first {
                        source.clone()
                    } else {
                        serde_json::Value::Null
                    },
                    cancel: cancel.clone(),
                    hub: hub.clone(),
                    manager: Some(Arc::clone(&surface.manager)),
                };
                if first && is_prompt {
                    dsh_host::run_turn(context).await;
                } else {
                    dsh_host::run_continuation(context).await;
                }
                first = false;
                let pending = dsh_host::Inbox::from_handle(handle_for_turns.clone())
                    .map(|inbox| inbox.has_pending())
                    .unwrap_or(false);
                if !pending {
                    break;
                }
            }
            surface.dispose().await;
        });
    }
}

impl dsh_host::TurnRunner for ProductTurnRunner {
    fn attach(&self, hub: Arc<EventHub>) {
        let _ = self.hub.set(hub);
    }

    fn cancel(&self, session_id: &str) {
        if let Some(cancel) = self
            .cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
        {
            cancel.cancel();
        }
    }

    fn spawn(
        &self,
        handle: dsh_session::SessionHandle,
        cursor: u64,
        input: Vec<serde_json::Value>,
        source: serde_json::Value,
    ) {
        self.spawn_inner(handle, cursor, Some((input, source)));
    }

    fn spawn_continuation(&self, handle: dsh_session::SessionHandle, cursor: u64) {
        self.spawn_inner(handle, cursor, None);
    }
}

fn runner_route(described: &serde_json::Value) -> (String, String, String) {
    let namespace = described["namespaces"].as_array().and_then(|namespaces| {
        namespaces
            .iter()
            .find(|namespace| namespace["ns"] == "llm-deepseek")
            .or_else(|| {
                namespaces.iter().find(|namespace| {
                    namespace["ns"]
                        .as_str()
                        .is_some_and(|ns| ns.starts_with("llm-"))
                })
            })
    });
    let provider = namespace
        .and_then(|namespace| namespace["ns"].as_str())
        .and_then(|ns| ns.strip_prefix("llm-"))
        .map(str::to_owned)
        .or_else(|| std::env::var("DEEPSEEK_PROVIDER").ok())
        .unwrap_or_else(|| "deepseek".to_owned());
    let model = namespace
        .and_then(|namespace| namespace["value"]["models"][0].as_str())
        .map(str::to_owned)
        .or_else(|| std::env::var("DEEPSEEK_MODEL").ok())
        .unwrap_or_else(|| "deepseek-chat".to_owned());
    let reference = namespace
        .and_then(|namespace| namespace["value"]["apiKeyEnv"].as_str())
        .map(str::to_owned)
        .or_else(|| std::env::var("DEEPSEEK_API_KEY_REF").ok())
        .unwrap_or_else(|| "DEEPSEEK_API_KEY".to_owned());
    (provider, model, reference)
}

/// Headers billion-context needs to bind a model request to a DSH session.
fn bili_plugin_headers(
    plugin_base_url: Option<&str>,
    conversation: Option<&str>,
    model: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut headers = std::collections::BTreeMap::new();
    if let Some(conversation) = conversation
        && plugin_base_url.is_some()
    {
        headers.insert("x-bili-plugin".to_owned(), "dsh".to_owned());
        headers.insert(
            "x-bili-plugin-conversation".to_owned(),
            conversation.to_owned(),
        );
        headers.insert("x-bili-plugin-model".to_owned(), model.to_owned());
    }
    headers
}

/// Build the request-time adapter for one turn from the current credential
/// store, falling back to the launch environment. Omission is the oracle's
/// request-time `MISSING_CREDENTIAL` refusal, not a host-startup refusal.
///
/// The DeepSeek account route (or a machine with only a stored account sign-in)
/// authenticates with `x-dsh-auth-token`; the API-key route keeps the bearer
/// key. The key/grant is re-read per turn so either sign-in method works without
/// restarting the host.
fn runner_adapter(
    home: &std::path::Path,
    reference: &str,
    provider: &str,
    plugin_base_url: Option<&str>,
    conversation: Option<&str>,
    model: &str,
) -> Result<Arc<dyn dsh_llm::LlmAdapter>, dsh_types::LlmFailure> {
    let stored_key = dsh_host::resolve_credential(home, reference);
    let env_key = std::env::var("DEEPSEEK_API_KEY").ok();
    let account_token = dsh_host::resolve_account_token(home);
    let account_route = provider == "deepseek-account";
    let base_url = || {
        plugin_base_url
            .map(ToOwned::to_owned)
            .or_else(|| std::env::var("DEEPSEEK_BASE_URL").ok())
            .unwrap_or_else(|| dsh_llm_deepseek::DEFAULT_BASE_URL.to_owned())
    };
    let plugin_headers = || bili_plugin_headers(plugin_base_url, conversation, model);
    if let Some(token) = account_token
        && (account_route || (stored_key.is_none() && env_key.is_none()))
    {
        let config = dsh_llm_deepseek::DeepSeekConfig {
            base_url: base_url(),
            api_key: String::new(),
            max_tokens: 256_000,
            thinking: true,
            effort: None,
            product: "deepseek-harness-rust/0.1.0".to_owned(),
            user_id: None,
            extensions: dsh_llm_deepseek::DshExtensions::default(),
        };
        let mut headers = plugin_headers();
        headers.insert(dsh_account::ACCOUNT_TOKEN_HEADER.to_owned(), token);
        return Ok(Arc::new(
            dsh_llm_deepseek::DeepSeekAdapter::with_auth_headers(config, provider, headers),
        ));
    }
    let Some(api_key) = stored_key.or(env_key) else {
        let failure = dsh_web::missing_credential(reference);
        return Err(dsh_types::LlmFailure {
            message: failure.message,
            code: failure.code,
            status: None,
            provider_retry_after_ms: None,
            request_id: None,
            offload_images: None,
        });
    };
    let config = dsh_llm_deepseek::DeepSeekConfig {
        base_url: base_url(),
        api_key,
        max_tokens: 256_000,
        thinking: true,
        effort: None,
        product: "deepseek-harness-rust/0.1.0".to_owned(),
        user_id: None,
        extensions: dsh_llm_deepseek::DshExtensions::default(),
    };
    let mut headers = plugin_headers();
    if headers.is_empty() {
        return Ok(Arc::new(dsh_llm_deepseek::DeepSeekAdapter::new(config)));
    }
    headers.insert(
        "authorization".to_owned(),
        format!("Bearer {}", config.api_key),
    );
    headers.insert("x-api-key".to_owned(), config.api_key.clone());
    Ok(Arc::new(
        dsh_llm_deepseek::DeepSeekAdapter::with_auth_headers(config, provider, headers),
    ))
}

/// Build the desktop runner from the profile route and credential store. It is
/// always mounted so Sessions, automation, and the rest of the live surface
/// exist before a key is added; the missing key becomes a request-time error.
pub fn product_runner(
    home: &std::path::Path,
    settings: &dsh_web::SettingsView,
    bridge: Option<&Arc<dsh_plugin_bridge::PluginBridge>>,
    base_url: Option<String>,
    questions: Arc<dsh_host::BrowserQuestionChannel>,
) -> Arc<dyn dsh_host::TurnRunner> {
    let (provider, model, reference) = runner_route(&settings.describe());
    let cwd = std::env::current_dir().unwrap_or_default();
    let system = dsh_system_prompt::SystemPromptBuilder::new()
        .persona(&model)
        .environment(&cwd.to_string_lossy())
        .render();
    let sidecar_skills = bridge
        .map(|bridge| {
            vec![Arc::new(dsh_host::SidecarSkills::new(Arc::clone(bridge)))
                as Arc<dyn dsh_skill::SkillProvider>]
        })
        .unwrap_or_default();
    Arc::new(ProductTurnRunner {
        home: home.to_path_buf(),
        reference,
        provider,
        model,
        system,
        base_url,
        bridge: bridge.cloned(),
        sidecar_skills,
        questions,
        hub: std::sync::OnceLock::new(),
        cancellations: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        active: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
    })
}
