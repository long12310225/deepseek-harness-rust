//! `dsh` launcher: the headless one-shot app and the SDK stdio app.

#![forbid(unsafe_code)]

use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{AgentLoop, LoopConfig, LoopError};
use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, StreamChunk};
use dsh_llm_deepseek::{DeepSeekAdapter, DeepSeekConfig};
use dsh_llm_openai::{OpenAiAdapter, OpenAiConfig};
use dsh_session::{SessionHeader, SessionStore};
use dsh_system_prompt::SystemPromptBuilder;
use dsh_types::{LlmFailure, SessionId};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

use dsh_cli::headless_app::{self, HeadlessInvocation, HeadlessParse};
use dsh_cli::launcher::{self, BootableProfile, Invocation, ProfileResolution};
use dsh_cli::sdk_app::{self, Frame};

/// Harness version the plugin sidecar and profile preflight understand.
///
/// This stays at the oracle compatibility version while the package has its
/// own release version; plugin engine ranges name the oracle harness version.
const HARNESS_VERSION: &str = "0.3.0-rc.2";

/// Version reported by `dsh --version`.
const VERSION: &str = HARNESS_VERSION;

/// The model route this build uses when no explicit selection is configured.
const DEFAULT_PROVIDER: &str = "deepseek-official";
/// The model this build uses when no explicit selection is configured.
const DEFAULT_MODEL: &str = "deepseek-v4-flash";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = run_cli(&argv);
    // `process::exit` skips the runtime's shutdown flush, so drain both
    // buffered streams before leaving.
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(code);
}

/// Resolve one invocation and run it, returning the process exit code.
fn run_cli(argv: &[String]) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let invocation = match launcher::parse(argv, VERSION, &mut out, &mut err) {
        Ok(invocation) => invocation,
        Err(error) => {
            eprintln!("dsh: {error}");
            return 1;
        }
    };
    match invocation {
        Invocation::Exit { code } => code,
        Invocation::Profile(invocation) => boot_profile(invocation),
        Invocation::Setup { args } => dsh_cli::tui::setup::run(&args),
        Invocation::Plugin(invocation) => dsh_cli::plugin::run(&invocation),
        Invocation::DumpConfig(invocation) => dsh_cli::dump::run_config(&invocation),
        Invocation::DumpConfigSchema(invocation) => dsh_cli::dump::run_schema(&invocation),
    }
}

/// Resolve the selected profile and dispatch to the app it boots.
fn boot_profile(invocation: launcher::ProfileInvocation) -> i32 {
    match launcher::resolve_profile(&invocation.profile) {
        Err(error) => {
            eprintln!("Error: {}", error.message());
            1
        }
        Ok(ProfileResolution::Unsupported(unsupported)) => {
            eprintln!(
                "Error: dsh: profile \"{}\" needs the Cordis profile host, which this build does not provide yet (Wave 7)",
                unsupported.profile
            );
            1
        }
        Ok(ProfileResolution::Supported(kind)) => match kind {
            BootableProfile::Headless => run_headless_app(&invocation.args),
            BootableProfile::Sdk | BootableProfile::SdkMinimal => {
                run_sdk_app(&invocation.profile, &invocation.args)
            }
            BootableProfile::Web => dsh_cli::web::run(&invocation),
            BootableProfile::Acp => dsh_cli::acp::run(&invocation),
            BootableProfile::Tui => dsh_cli::tui::run(&invocation.args),
        },
    }
}

/// Build the multi-threaded runtime every async app runs on.
fn runtime() -> tokio::runtime::Runtime {
    // INFALLIBLE: building a multi-threaded runtime with both drivers enabled
    // fails only when the OS refuses a thread or an I/O driver, which no
    // invocation can recover from.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

/// Parse and run the headless app.
fn run_headless_app(args: &[String]) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let parsed = match headless_app::parse(args, std::io::stdin().is_terminal(), &mut out, &mut err)
    {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("dsh: {error}");
            return 1;
        }
    };
    match parsed {
        HeadlessParse::Exit { code } => code,
        HeadlessParse::Run(invocation) => runtime().block_on(run_headless(invocation)),
    }
}

/// Run one task through the agent loop and report its outcome.
async fn run_headless(options: HeadlessInvocation) -> i32 {
    let task = match options.task.as_deref() {
        Some("-") | None => read_stdin(),
        Some(task) => task.to_owned(),
    };
    if task.trim().is_empty() {
        return fail(
            &options,
            "a task is required, for example: dsh --profile headless \"run the tests\"",
        );
    }
    let provider = std::env::var("DSH_PROVIDER").unwrap_or_else(|_| DEFAULT_PROVIDER.to_owned());
    let model = std::env::var("DSH_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned());
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let adapter: Arc<dyn LlmAdapter> = if provider == DEFAULT_PROVIDER {
        match DeepSeekConfig::from_env() {
            Ok(config) => Arc::new(DeepSeekAdapter::new(config)),
            // The oracle mounts the route and fails its first request, so the
            // run still records its turn and step before the structured error.
            Err(failure) => Arc::new(FailingAdapter::new(&provider, failure)),
        }
    } else {
        match openai_adapter(&provider) {
            Ok(adapter) => Arc::from(adapter),
            Err(message) => return fail(&options, &message),
        }
    };

    let session_id = options
        .session_id
        .clone()
        .unwrap_or_else(|| format!("session-{}", uuid::Uuid::new_v4()));
    let mut header = SessionHeader::new(
        SessionId::new(session_id.clone()),
        dsh_session::now_millis(),
    );
    header.cwd = Some(cwd.to_string_lossy().into_owned());
    let system = SystemPromptBuilder::new()
        .persona(&model)
        .environment(&cwd.to_string_lossy())
        .render();
    let permissions = match dsh_cli::permission::PermissionSetup::resolve(
        options.permission_mode.as_deref(),
        options.approval_policy.as_deref(),
    ) {
        Ok(permissions) => permissions,
        Err(message) => return fail(&options, &message),
    };
    let add_dirs: Vec<PathBuf> = options.add_dirs.iter().map(PathBuf::from).collect();
    let sandbox = match permissions.sandbox(&cwd, &add_dirs) {
        Ok(sandbox) => sandbox,
        Err(message) => return fail(&options, &message),
    };
    let fs = match sandbox.filesystem(&cwd, &add_dirs) {
        Ok(fs) => fs,
        Err(error) => return fail(&options, &error.to_string()),
    };
    let shell_sandbox =
        dsh_cli::wiring::ShellSandbox::from_setup(&sandbox, Arc::clone(&permissions.approval));
    let mut agent = Agent::new(
        AgentId::new(format!("agent-{session_id}")),
        SessionStore::new(header),
    );
    // The oracle pins every fresh session with the selected preset and its two
    // knob facts; the events are log-only.
    if let Err(message) = permissions.record(&agent.session) {
        return fail(&options, &message);
    }
    let runtime_context = permissions.runtime_context(&cwd);
    let mut pipeline = permissions.pipeline;
    if let Err(message) = dsh_cli::spill::mount_from_env(&mut pipeline) {
        return fail(&options, &message);
    }
    let pipeline = Arc::new(pipeline);
    let bridge = match dsh_cli::sidecar::start_from_env(HARNESS_VERSION).await {
        Ok(bridge) => bridge,
        Err(message) => return fail(&options, &message),
    };
    let surface = match dsh_cli::wiring::compose(dsh_cli::wiring::SurfaceRequest {
        adapter: Arc::clone(&adapter),
        bridge,
        bridge_owned: true,
        pipeline,
        fs,
        shell_sandbox,
        jobs: Arc::new(dsh_jobs::JobRegistry::new()),
        skills_root: &cwd.join(".kilo/skills"),
        skill_providers: &[],
        cwd: &cwd,
        provider: &provider,
        model: &model,
        session: agent.session.clone(),
        root_agent_id: agent.id.to_string(),
        system,
    })
    .await
    {
        Ok(surface) => surface,
        Err(error) => return fail(&options, &error),
    };
    let mut config = LoopConfig::new(provider, model);
    config.runtime_context = runtime_context;
    config.working_dir = cwd.clone();
    config.system = Some(surface.system.clone());
    config.pre_step = surface.pre_step.clone();
    let agent_loop = AgentLoop::new(
        adapter.as_ref(),
        surface.registry.as_ref(),
        surface.pipeline.as_ref(),
        config,
    );
    // The host drives root turns, so root activity is published for discovery.
    let root_id = agent.id.to_string();
    surface.manager.set_agent_running(&root_id, true);
    let run_signal = CancellationToken::new();
    let mut result = agent_loop
        .run_turn(
            &mut agent,
            vec![json!({"type": "text", "text": task})],
            json!({"kind": "user"}),
            run_signal.clone(),
        )
        .await;
    // The oracle keeps the headless root alive until its descendant tree is
    // idle; a settlement appended after the last turn starts one more turn.
    while result.is_ok() {
        let pending = has_pending_settlement(&agent.session);
        if !surface.manager.subtree_running(&root_id) && !pending {
            break;
        }
        if pending {
            result = agent_loop
                .continue_turn(&mut agent, run_signal.clone())
                .await;
        } else if surface
            .manager
            .wait_for_subtree_settlement(&root_id, &run_signal)
            .await
            .is_err()
        {
            break;
        }
    }
    surface.manager.set_agent_running(&root_id, false);
    let artifact = agent.session.snapshot();
    // A degraded confined preset reports once, and only when a tool actually
    // ran: a run that never invokes one keeps its recorded stderr.
    let tool_ran = artifact
        .events
        .iter()
        .any(|event| event.event_type == "tool/result");
    if let Some(diagnostic) = sandbox.tool_diagnostic(tool_ran) {
        eprintln!("{diagnostic}");
    }
    if options.json {
        emit_json(&session_id, &cwd, &artifact);
    } else {
        // The oracle prints the folded final text (empty when the turn failed
        // before any assistant message) before it reports a failed turn, so a
        // credential refusal still leaves one stdout line.
        let text = last_assistant_text(&artifact).unwrap_or_default();
        println!("{text}");
    }
    let code = match result {
        Ok(_) => 0,
        Err(LoopError::Llm(failure)) => {
            eprintln!("dsh: {}: {}", failure.code, failure.message);
            1
        }
        Err(error) => fail(&options, &error.to_string()),
    };
    // Disposing after the report keeps a failed run's exit code intact; live
    // children are cancelled and joined, and every MCP server is closed.
    surface.dispose().await;
    code
}

/// An adapter whose first request fails with a fixed structured failure.
///
/// This models the oracle's credential-less DeepSeek route: the adapter is
/// mounted, and resolving the API key fails the model request rather than
/// refusing to start the run.
struct FailingAdapter {
    provider: String,
    failure: LlmFailure,
}

impl FailingAdapter {
    fn new(provider: &str, failure: LlmFailure) -> Self {
        Self {
            provider: provider.to_owned(),
            failure,
        }
    }
}

#[async_trait::async_trait]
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

fn sdk_subagent_notification(
    lifecycle: &dsh_subagent::SubagentLifecycle,
) -> Option<(&'static str, Value)> {
    match lifecycle {
        dsh_subagent::SubagentLifecycle::Start {
            parent_session_id,
            id,
            ..
        } => Some((
            "subagent.started",
            json!({"parentSessionId": parent_session_id, "childSessionId": id}),
        )),
        dsh_subagent::SubagentLifecycle::End { local: false, .. } => None,
        dsh_subagent::SubagentLifecycle::End {
            provider,
            parent_session_id,
            id,
            local: true,
            stop_reason,
            last_assistant_message,
            ..
        } => {
            let mut params = json!({
                "provider": provider,
                "agentId": id,
                "parentSessionId": parent_session_id,
                "childSessionId": id,
                "status": if matches!(stop_reason, dsh_subagent::StopReason::Completed) {
                    "ok"
                } else {
                    "error"
                },
                "stopReason": stop_reason.as_str(),
            });
            if let Some(message) = last_assistant_message {
                params["lastAssistantMessage"] = json!(message);
            }
            Some(("subagent.finished", params))
        }
    }
}

fn has_pending_settlement(session: &dsh_session::SessionHandle) -> bool {
    let events = session.snapshot().events;
    let start = events
        .iter()
        .rposition(|event| event.event_type == "turn/end")
        .map_or(0, |index| index + 1);
    events[start..].iter().any(|event| {
        event.event_type == "user/message"
            && event
                .data
                .get("source")
                .and_then(|source| source.get("kind"))
                .and_then(Value::as_str)
                == Some("subagent-settled")
    })
}

/// Report an unexpected run failure the way the one-shot runner does.
fn fail(options: &HeadlessInvocation, message: &str) -> i32 {
    if options.json {
        println!("{}", json!({"type": "error", "message": message}));
    }
    eprintln!("dsh: {message}");
    1
}

/// Read the whole of stdin as the task text.
fn read_stdin() -> String {
    let mut text = String::new();
    if std::io::stdin().read_to_string(&mut text).is_err() {
        return String::new();
    }
    text
}

/// The preferred provider route when it is not the DeepSeek official one.
fn openai_adapter(provider: &str) -> Result<Box<dyn LlmAdapter>, String> {
    let base_url =
        std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".to_owned());
    let api_key = std::env::var("OPENAI_API_KEY")
        .map_err(|_| "OPENAI_API_KEY is required for this provider route".to_owned())?;
    Ok(Box::new(OpenAiAdapter::new(OpenAiConfig {
        provider: provider.to_owned(),
        base_url,
        api_key,
        max_tokens: 256_000,
        headers: Vec::new(),
    })))
}

fn last_assistant_text(artifact: &dsh_session::SessionArtifact) -> Option<String> {
    artifact.events.iter().rev().find_map(|event| {
        if event.event_type != "assistant/message" {
            return None;
        }
        let content = event.data.get("message")?.get("content")?.as_array()?;
        let text = content
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("");
        if text.is_empty() { None } else { Some(text) }
    })
}

/// Project the run to the oracle's newline-delimited JSON event stream.
fn emit_json(session_id: &str, cwd: &std::path::Path, artifact: &dsh_session::SessionArtifact) {
    println!(
        "{}",
        json!({"type": "session", "sessionId": session_id, "cwd": cwd})
    );
    let mut usage: Option<Value> = None;
    for event in &artifact.events {
        match event.event_type.as_str() {
            "turn/start" => {
                println!(
                    "{}",
                    json!({"type": "status", "phase": "turn_start", "turn": event.data["turn"]})
                );
            }
            "step/start" => {
                println!(
                    "{}",
                    json!({"type": "status", "phase": "step_start", "turn": event.data["turn"], "step": event.data["step"]})
                );
            }
            "assistant/message" => {
                usage = event.data.get("usage").cloned();
                let text = event
                    .data
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(Value::as_array)
                    .map(|content| {
                        content
                            .iter()
                            .filter_map(|block| block.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
                if !text.is_empty() {
                    println!("{}", json!({"type": "text", "text": text}));
                }
            }
            "step/end" => {
                let mut status = json!({"type": "status", "phase": "step_end", "turn": event.data["turn"], "step": event.data["step"]});
                if let Some(usage) = usage.take() {
                    status["usage"] = usage;
                }
                println!("{status}");
            }
            "turn/end" => {
                println!(
                    "{}",
                    json!({"type": "status", "phase": "turn_end", "turn": event.data["turn"], "reason": event.data["reason"]})
                );
            }
            _ => {}
        }
    }
    let reason = artifact
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "turn/end")
        .and_then(|event| event.data.get("reason"))
        .cloned()
        .unwrap_or_else(|| json!({"kind": "completed"}));
    let text = last_assistant_text(artifact).unwrap_or_default();
    println!(
        "{}",
        json!({"type": "final", "sessionId": session_id, "reason": reason, "text": text})
    );
}

struct SdkState {
    provider: String,
    model: String,
    cwd: PathBuf,
    agent: Option<Agent>,
    /// Whether the degraded-sandbox diagnostic was already reported.
    degradation_reported: bool,
}

/// Parse and run the SDK stdio app.
fn run_sdk_app(profile: &str, args: &[String]) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    match sdk_app::parse(args, profile, &mut out, &mut err) {
        Ok(sdk_app::SdkParse::Exit { code }) => code,
        Ok(sdk_app::SdkParse::Run) => runtime().block_on(run_sdk()),
        Err(error) => {
            eprintln!("dsh: {error}");
            1
        }
    }
}

/// Serve newline-delimited JSON-RPC until shutdown or stdin EOF.
async fn run_sdk() -> i32 {
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut stdout = tokio::io::stdout();
    let mut state: Option<SdkState> = None;
    loop {
        let line = match line_rx.recv().await {
            Some(line) => line,
            None => return 0,
        };
        match sdk_app::parse_frame(&line) {
            Frame::Request { id, method, params } => {
                if !sdk_app::is_known_method(&method) {
                    let frame = sdk_app::error_response(
                        &id,
                        sdk_app::INTERNAL_ERROR,
                        &sdk_app::unknown_method_message(&method),
                    );
                    if write_frame(&mut stdout, &frame).await.is_err() {
                        return 1;
                    }
                    continue;
                }
                if sdk_app::requires_initialize(&method) && state.is_none() {
                    let frame = sdk_app::error_response(
                        &id,
                        sdk_app::INTERNAL_ERROR,
                        sdk_app::NOT_INITIALIZED,
                    );
                    if write_frame(&mut stdout, &frame).await.is_err() {
                        return 1;
                    }
                    continue;
                }
                let (frame, exit) = match method.as_str() {
                    "initialize" => {
                        state = Some(initialize_state(&params));
                        (
                            sdk_app::success_response(
                                &id,
                                json!({"serverInfo": {"name": "deepseek-harness-sdk-runtime", "version": "0.0.1"}}),
                            ),
                            false,
                        )
                    }
                    "shutdown" => (sdk_app::success_response(&id, json!({})), true),
                    "session/wait" => (sdk_app::success_response(&id, json!({})), false),
                    "session/prompt" => match state.as_mut() {
                        None => (
                            sdk_app::error_response(
                                &id,
                                sdk_app::INTERNAL_ERROR,
                                sdk_app::NOT_INITIALIZED,
                            ),
                            false,
                        ),
                        Some(current) => {
                            let response =
                                run_sdk_prompt(current, Some(&id), &params, &mut stdout).await;
                            match response {
                                Ok(Some(frame)) => (frame, false),
                                Ok(None) => continue,
                                Err(message) => {
                                    eprintln!("dsh: {message}");
                                    return 1;
                                }
                            }
                        }
                    },
                    other => (
                        sdk_app::error_response(
                            &id,
                            sdk_app::INTERNAL_ERROR,
                            &format!("{other} is not implemented by the Rust SDK runtime yet"),
                        ),
                        false,
                    ),
                };
                if write_frame(&mut stdout, &frame).await.is_err() {
                    return 1;
                }
                if exit {
                    // The SDK client asked to stop but may keep its write end
                    // open. The stdin reader is a blocking task, so returning
                    // from the runtime would wait for that read forever; the
                    // response above is flushed, so leave now.
                    std::process::exit(0);
                }
            }
            Frame::Notification { method, params } => {
                if method == "session/prompt"
                    && let Some(current) = state.as_mut()
                    && let Err(message) = run_sdk_prompt(current, None, &params, &mut stdout).await
                {
                    eprintln!("dsh: {message}");
                    return 1;
                }
            }
            // Malformed lines and stray responses are ignored.
            Frame::Response { .. } | Frame::Ignored => {}
        }
    }
}

fn initialize_state(params: &serde_json::Map<String, Value>) -> SdkState {
    let provider = params
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_PROVIDER)
        .to_owned();
    let model = params
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_MODEL)
        .to_owned();
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    SdkState {
        provider,
        model,
        cwd,
        agent: None,
        degradation_reported: false,
    }
}

/// Drive one `session/prompt` through the agent loop and project its events.
async fn run_sdk_prompt(
    current: &mut SdkState,
    id: Option<&Value>,
    params: &serde_json::Map<String, Value>,
    stdout: &mut tokio::io::Stdout,
) -> Result<Option<Value>, String> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("session-sdk")
        .to_owned();
    let content = params
        .get("contentBlocks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if current
        .agent
        .as_ref()
        .is_some_and(|agent| agent.session_id().as_str() != session_id)
    {
        current.agent = None;
    }
    let permissions = dsh_cli::permission::PermissionSetup::resolve(None, None)?;
    let sandbox = permissions.sandbox(&current.cwd, &[])?;
    let fs = sandbox
        .filesystem(&current.cwd, &[])
        .map_err(|error| error.to_string())?;
    let shell_sandbox =
        dsh_cli::wiring::ShellSandbox::from_setup(&sandbox, Arc::clone(&permissions.approval));
    let start = current
        .agent
        .as_ref()
        .map_or(0, |agent| agent.session.next_seq().get() as usize);
    if current.agent.is_none() {
        let mut header = SessionHeader::new(
            SessionId::new(session_id.clone()),
            dsh_session::now_millis(),
        );
        header.cwd = Some(current.cwd.to_string_lossy().into_owned());
        let agent = Agent::new(
            AgentId::new(format!("agent-{session_id}")),
            SessionStore::new(header),
        );
        permissions.record(&agent.session)?;
        current.agent = Some(agent);
    }
    let agent = current.agent.as_mut().expect("agent");
    write_frame(
        stdout,
        &sdk_app::notification(
            "session.status",
            json!({"sessionId": session_id, "status": "running"}),
        ),
    )
    .await?;
    let adapter: Arc<dyn LlmAdapter> = if current.provider == DEFAULT_PROVIDER {
        Arc::new(DeepSeekAdapter::new(DeepSeekConfig::from_env().map_err(
            |failure| format!("{}: {}", failure.code, failure.message),
        )?))
    } else {
        Arc::from(openai_adapter(&current.provider)?)
    };
    let runtime_context = permissions.runtime_context(&current.cwd);
    let mut pipeline = permissions.pipeline;
    dsh_cli::spill::mount_from_env(&mut pipeline)?;
    let pipeline = Arc::new(pipeline);
    let jobs = Arc::new(dsh_jobs::JobRegistry::new());
    let skills_root = current.cwd.join(".kilo/skills");
    let system_seed = SystemPromptBuilder::new()
        .persona(&current.model)
        .environment(&current.cwd.to_string_lossy())
        .render();
    let surface = dsh_cli::wiring::compose_selected(
        dsh_cli::wiring::SurfaceRequest {
            adapter: Arc::clone(&adapter),
            bridge: None,
            bridge_owned: false,
            pipeline: Arc::clone(&pipeline),
            fs,
            shell_sandbox,
            jobs,
            skills_root: &skills_root,
            skill_providers: &[],
            cwd: &current.cwd,
            provider: &current.provider,
            model: &current.model,
            session: agent.session.clone(),
            root_agent_id: format!("agent-{session_id}"),
            system: system_seed,
        },
        dsh_cli::wiring::SurfaceSelection::from_env()?,
    )
    .await?;
    let mut config = LoopConfig::new(current.provider.clone(), current.model.clone());
    config.runtime_context = runtime_context;
    config.system = Some(surface.system.clone());
    config.working_dir = current.cwd.clone();
    let agent_loop = AgentLoop::new(adapter.as_ref(), &surface.registry, &pipeline, config);
    let lifecycle_events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let sink_events = Arc::clone(&lifecycle_events);
    surface
        .manager
        .set_lifecycle_sink(Arc::new(move |lifecycle| {
            if let Some((method, params)) = sdk_subagent_notification(&lifecycle) {
                sink_events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(sdk_app::notification(method, params));
            }
        }));
    let run_signal = CancellationToken::new();
    let mut result = agent_loop
        .run_turn(
            &mut *agent,
            content,
            json!({"kind": "user"}),
            run_signal.clone(),
        )
        .await;
    let root_id = format!("agent-{session_id}");
    while result.is_ok() {
        let pending = has_pending_settlement(&agent.session);
        if !surface.manager.subtree_running(&root_id) && !pending {
            break;
        }
        if pending {
            result = agent_loop
                .continue_turn(&mut *agent, run_signal.clone())
                .await;
        } else if surface
            .manager
            .wait_for_subtree_settlement(&root_id, &run_signal)
            .await
            .is_err()
        {
            break;
        }
    }
    let lifecycle: Vec<Value> = lifecycle_events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
        .collect();
    for notification in lifecycle {
        write_frame(stdout, &notification).await?;
    }
    surface.dispose().await;
    let artifact = agent.session.snapshot();
    // Report a degraded confined preset once, and only once a tool actually
    // ran, so the recorded SDK cases keep their stderr.
    let tool_ran = artifact.events[start..]
        .iter()
        .any(|event| event.event_type == "tool/result");
    if !current.degradation_reported
        && let Some(diagnostic) = sandbox.tool_diagnostic(tool_ran)
    {
        eprintln!("{diagnostic}");
        current.degradation_reported = true;
    }
    for event in &artifact.events[start..] {
        write_frame(
            stdout,
            &sdk_app::notification(
                "session.event",
                json!({"sessionId": session_id, "event": session_event_json(event)}),
            ),
        )
        .await?;
    }
    let _ = write_frame(
        stdout,
        &sdk_app::notification(
            "session.status",
            json!({"sessionId": session_id, "status": "idle"}),
        ),
    )
    .await;
    let Some(id) = id else {
        return Ok(None);
    };
    match result {
        Ok(outcome) => Ok(Some(sdk_app::success_response(
            id,
            json!({"messageId": outcome.user_message_id}),
        ))),
        Err(error) => Ok(Some(sdk_app::error_response(
            id,
            sdk_app::INTERNAL_ERROR,
            &error.to_string(),
        ))),
    }
}

async fn write_frame(stdout: &mut tokio::io::Stdout, value: &Value) -> Result<(), String> {
    stdout
        .write_all(format!("{value}\n").as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    stdout.flush().await.map_err(|error| error.to_string())
}

fn session_event_json(event: &dsh_session::SessionEvent) -> Value {
    let mut row = serde_json::Map::new();
    row.insert("type".to_owned(), Value::String(event.event_type.clone()));
    row.insert("seq".to_owned(), json!(event.seq.get()));
    row.insert("time".to_owned(), json!(event.time));
    row.insert("data".to_owned(), event.data.clone());
    if event.ignorable {
        row.insert("ignorable".to_owned(), Value::Bool(true));
    }
    if !event.source_event_seqs.is_empty() {
        row.insert("sourceEventSeqs".to_owned(), json!(event.source_event_seqs));
    }
    if let Some(operation) = event.surface_op {
        row.insert(
            "surfaceOp".to_owned(),
            match operation {
                dsh_session::SurfaceOp::Append => Value::String("append".to_owned()),
                dsh_session::SurfaceOp::Replace { start, end } => {
                    json!({"op": "replace", "startSeq": start.get(), "endSeq": end.get()})
                }
            },
        );
    }
    Value::Object(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_subagent_notifications_follow_the_oracle_projection() {
        let start = dsh_subagent::SubagentLifecycle::Start {
            run_id: 1,
            provider: "spawn".to_owned(),
            parent_session_id: "s-parent".to_owned(),
            id: "agent-1".to_owned(),
            local: true,
        };
        let (method, params) = sdk_subagent_notification(&start).expect("started");
        assert_eq!(method, "subagent.started");
        assert_eq!(
            params,
            json!({"parentSessionId": "s-parent", "childSessionId": "agent-1"})
        );
        let end = dsh_subagent::SubagentLifecycle::End {
            run_id: 1,
            provider: "spawn".to_owned(),
            parent_session_id: "s-parent".to_owned(),
            id: "agent-1".to_owned(),
            local: true,
            stop_reason: dsh_subagent::StopReason::Completed,
            last_assistant_message: Some(vec![json!({"type": "text", "text": "ok"})]),
        };
        let (method, params) = sdk_subagent_notification(&end).expect("finished");
        assert_eq!(method, "subagent.finished");
        assert_eq!(params["status"], "ok");
        assert_eq!(params["stopReason"], "completed");
        assert_eq!(params["lastAssistantMessage"][0]["text"], "ok");
        let remote = dsh_subagent::SubagentLifecycle::End {
            run_id: 1,
            provider: "spawn".to_owned(),
            parent_session_id: "s-parent".to_owned(),
            id: "agent-1".to_owned(),
            local: false,
            stop_reason: dsh_subagent::StopReason::Completed,
            last_assistant_message: None,
        };
        assert!(sdk_subagent_notification(&remote).is_none());
    }
}
