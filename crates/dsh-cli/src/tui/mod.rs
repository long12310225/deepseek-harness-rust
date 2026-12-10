//! The interactive terminal mode (`dsh --profile tui`) and the setup wizard.
//!
//! Layout and interaction follow the reference agent TUI: a banner, a scrolling
//! transcript with user/assistant/tool bubbles, a command-completion panel, a
//! multi-line editor, two status bars, themed palettes, and a footer of keys.
//! The heavy work (surface composition and every turn) runs on a Tokio runtime;
//! the terminal loop stays synchronous and drains Session events every frame.

pub mod config;
pub mod render;
pub mod setup;
pub mod state;
pub mod tee;
pub mod term;
pub mod theme;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{AgentLoop, LoopConfig};
use dsh_llm::LlmAdapter;
use dsh_session::{
    SessionArtifact, SessionHandle, SessionHeader, SessionPersist, SessionStore, now_millis,
};
use dsh_system_prompt::SystemPromptBuilder;
use dsh_types::SessionId;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use state::{App, InputState, command_prefix, complete_commands, help_text};
use tee::{TeeAdapter, UiEvent};
use theme::Theme;

/// Harness version the plugin sidecar and profile preflight understand.
const HARNESS_VERSION: &str = "0.2.3-alpha.3";
/// Background events are drained at least this often.
const TICK: Duration = Duration::from_millis(33);

/// One parsed interactive invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Options {
    resume: Option<String>,
    permission_mode: Option<String>,
    approval_policy: Option<String>,
    add_dirs: Vec<String>,
    model: Option<String>,
    provider: Option<String>,
    prompt: Option<String>,
}

enum Parsed {
    Run(Options),
    Exit(i32),
}

fn parse_args(args: &[String]) -> Result<Parsed, String> {
    let mut options = Options::default();
    let mut prompt: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        match argument {
            "-h" | "--help" => {
                print!("{}", crate::help::TUI_HELP);
                return Ok(Parsed::Exit(0));
            }
            "--" => {
                prompt.extend(args[index + 1..].iter().cloned());
                break;
            }
            "-r" | "--resume" => {
                index += 1;
                options.resume = Some(
                    args.get(index)
                        .ok_or_else(|| "error: --resume needs a session id".to_owned())?
                        .clone(),
                );
            }
            "--permission-mode" => {
                index += 1;
                options.permission_mode = Some(
                    args.get(index)
                        .ok_or_else(|| "error: --permission-mode needs a preset".to_owned())?
                        .clone(),
                );
            }
            "--approval-policy" => {
                index += 1;
                options.approval_policy = Some(
                    args.get(index)
                        .ok_or_else(|| "error: --approval-policy needs a policy".to_owned())?
                        .clone(),
                );
            }
            "--add-dir" => {
                index += 1;
                options.add_dirs.push(
                    args.get(index)
                        .ok_or_else(|| "error: --add-dir needs a path".to_owned())?
                        .clone(),
                );
            }
            "--model" => {
                index += 1;
                options.model = Some(
                    args.get(index)
                        .ok_or_else(|| "error: --model needs a model id".to_owned())?
                        .clone(),
                );
            }
            "--provider" => {
                index += 1;
                options.provider = Some(
                    args.get(index)
                        .ok_or_else(|| "error: --provider needs a route".to_owned())?
                        .clone(),
                );
            }
            value if value.starts_with('-') && value != "-" => {
                return Err(format!("error: unknown option '{value}'"));
            }
            value => prompt.push(value.to_owned()),
        }
        index += 1;
    }
    if !prompt.is_empty() {
        options.prompt = Some(prompt.join(" "));
    }
    Ok(Parsed::Run(options))
}

/// Run the interactive terminal app, returning the process exit code.
pub fn run(args: &[String]) -> i32 {
    let options = match parse_args(args) {
        Ok(Parsed::Exit(code)) => return code,
        Ok(Parsed::Run(options)) => options,
        Err(message) => {
            eprintln!("dsh: {message}");
            return 1;
        }
    };
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!(
            "dsh: the interactive terminal needs a TTY; use `dsh headless \"<task>\"` for piped input"
        );
        return 1;
    }
    let (mut state, mut app) = match build(&options) {
        Ok(built) => built,
        Err(message) => {
            eprintln!("dsh: {message}");
            return 1;
        }
    };
    // Replay any resumed history before the first frame.
    project(&state.session, &mut app);
    app.running = false;
    if config::resolve_credential(&state.credential).is_none() {
        app.push_system("未配置 API key。运行 `dsh --setup` 选择模型并保存 key。");
    }
    let code = match event_loop(&mut state, &mut app, options.prompt.clone()) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("dsh: {message}");
            1
        }
    };
    state.rt.block_on(state.surface.dispose());
    code
}

/// Everything one interactive session needs.
struct RuntimeState {
    rt: tokio::runtime::Runtime,
    surface: crate::wiring::ToolSurface,
    adapter: Arc<dyn LlmAdapter>,
    config: LoopConfig,
    session: SessionHandle,
    agent_id: String,
    credential: String,
    receiver: Receiver<UiEvent>,
    sender: Sender<UiEvent>,
}

fn build(options: &Options) -> Result<(RuntimeState, App), String> {
    let mut cli = config::load();
    if let Some(provider) = &options.provider {
        cli.provider = provider.clone();
    }
    if let Some(model) = &options.model {
        cli.model = model.clone();
    }
    cli.normalize();
    let provider = cli.provider.clone();
    let model = cli.model.clone();
    let cwd = std::env::current_dir().map_err(|error| format!("cannot resolve cwd: {error}"))?;
    let session_dir = crate::launcher::dsh_home()
        .unwrap_or_else(|| PathBuf::from(".dsh"))
        .join("sessions/cli");
    let (session, session_id, fresh) = open_session(&session_dir, options.resume.as_deref(), &cwd)?;
    let agent_id = format!("agent-{session_id}");

    let permissions = crate::permission::PermissionSetup::resolve(
        options.permission_mode.as_deref(),
        options.approval_policy.as_deref(),
    )?;
    let add_dirs: Vec<PathBuf> = options.add_dirs.iter().map(PathBuf::from).collect();
    let sandbox = permissions.sandbox(&cwd, &add_dirs)?;
    let fs = sandbox
        .filesystem(&cwd, &add_dirs)
        .map_err(|error| error.to_string())?;
    let shell_sandbox =
        crate::wiring::ShellSandbox::from_setup(&sandbox, Arc::clone(&permissions.approval));
    let runtime_context = permissions.runtime_context(&cwd);
    if fresh || session.latest_event_data("permission/preset").is_none() {
        permissions.record(&session)?;
    }
    let mut pipeline = permissions.pipeline;
    crate::spill::mount_from_env(&mut pipeline)?;
    let pipeline = Arc::new(pipeline);

    let rt = runtime();
    let bridge = match crate::launcher::dsh_home() {
        Some(home) => rt.block_on(crate::sidecar::start_for_profile(
            &home.join("profiles").join("tui"),
            HARNESS_VERSION,
        ))?,
        None => None,
    };
    let bridge = match bridge {
        Some(bridge) => Some(bridge),
        None => rt.block_on(crate::sidecar::start_from_env(HARNESS_VERSION))?,
    };
    let system = SystemPromptBuilder::new()
        .persona(&model)
        .environment(&cwd.to_string_lossy())
        .render();
    let real = config::build_adapter(&cli);
    let (sender, receiver) = mpsc::channel();
    let tee: Arc<dyn LlmAdapter> =
        Arc::new(TeeAdapter::new(real, sender.clone(), session_id.clone()));
    let surface = rt.block_on(crate::wiring::compose(crate::wiring::SurfaceRequest {
        adapter: Arc::clone(&tee),
        bridge,
        bridge_owned: true,
        pipeline,
        fs,
        shell_sandbox,
        jobs: Arc::new(dsh_jobs::JobRegistry::with_handle(rt.handle().clone())),
        skills_root: &cwd.join(".kilo/skills"),
        skill_providers: &[],
        cwd: &cwd,
        provider: &provider,
        model: &model,
        session: session.clone(),
        root_agent_id: agent_id.clone(),
        system,
    }))?;
    let mut loop_config = LoopConfig::new(provider.clone(), model.clone());
    loop_config.runtime_context = runtime_context;
    loop_config.working_dir = cwd.clone();
    loop_config.system = Some(surface.system.clone());
    loop_config.pre_step = surface.pre_step.clone();

    let workspace = cwd.file_name().map_or_else(
        || cwd.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let mut app = App::new(
        provider,
        model,
        session_id,
        if workspace.is_empty() {
            "/".to_owned()
        } else {
            workspace
        },
    );
    app.branch = git_branch(&cwd);
    let state = RuntimeState {
        rt,
        surface,
        adapter: tee,
        config: loop_config,
        session,
        agent_id,
        credential: cli.credential,
        receiver,
        sender,
    };
    Ok((state, app))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn git_branch(cwd: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// Open a persisted Session, or create a fresh one.
fn open_session(
    directory: &Path,
    resume: Option<&str>,
    cwd: &Path,
) -> Result<(SessionHandle, String, bool), String> {
    let session_id = resume
        .map(str::to_owned)
        .unwrap_or_else(|| format!("session-{}", uuid::Uuid::new_v4()));
    let path = directory.join(format!("{}.jsonl", sanitize_id(&session_id)));
    let mut fresh = true;
    let store = if let Some(_id) = resume {
        match std::fs::read_to_string(&path) {
            Ok(text) => match SessionArtifact::read_jsonl(&text) {
                Ok(artifact) => {
                    fresh = false;
                    SessionStore::from_artifact(artifact)
                }
                Err(error) => {
                    eprintln!(
                        "dsh: cannot read session {}: {error}; starting fresh",
                        path.display()
                    );
                    new_store(&session_id, cwd)
                }
            },
            Err(_) => new_store(&session_id, cwd),
        }
    } else {
        new_store(&session_id, cwd)
    };
    let persist = Arc::new(FilePersist::new(path));
    let handle = SessionHandle::with_persist(store, persist);
    Ok((handle, session_id, fresh))
}

fn new_store(session_id: &str, cwd: &Path) -> SessionStore {
    let mut header = SessionHeader::new(SessionId::new(session_id.to_owned()), now_millis());
    header.cwd = Some(cwd.to_string_lossy().into_owned());
    SessionStore::new(header)
}

fn sanitize_id(session_id: &str) -> String {
    let sanitized: String = session_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "session".to_owned()
    } else {
        sanitized
    }
}

/// Append-only persistence for one CLI Session.
#[derive(Debug)]
struct FilePersist {
    path: PathBuf,
    initialized: std::sync::atomic::AtomicBool,
}

impl FilePersist {
    fn new(path: PathBuf) -> Self {
        Self {
            initialized: std::sync::atomic::AtomicBool::new(path.is_file()),
            path,
        }
    }

    fn ensure_parent(&self) {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
    }
}

impl SessionPersist for FilePersist {
    fn append(&self, header: &SessionHeader, event: &dsh_session::SessionEvent) {
        use std::io::Write;
        self.ensure_parent();
        if !self.initialized.load(std::sync::atomic::Ordering::Relaxed) {
            let artifact = SessionArtifact {
                header: header.clone(),
                inherited_event_count: None,
                events: vec![event.clone()],
            };
            if let Ok(text) = artifact.write_jsonl_v4()
                && std::fs::write(&self.path, text).is_ok()
            {
                self.initialized
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return;
        }
        let mut line = event.json_row().to_string();
        line.push('\n');
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn replace(&self, artifact: &SessionArtifact) {
        self.ensure_parent();
        if let Ok(text) = artifact.write_jsonl_v4()
            && std::fs::write(&self.path, text).is_ok()
        {
            self.initialized
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

fn event_loop(
    state: &mut RuntimeState,
    app: &mut App,
    initial: Option<String>,
) -> Result<(), String> {
    let mut terminal = term::enter().map_err(|error| error.to_string())?;
    let mut cancel: Option<CancellationToken> = None;
    if let Some(prompt) = initial {
        submit_text(state, app, &mut cancel, prompt);
    }
    let outcome = (|| -> Result<(), String> {
        loop {
            drain_ui(state, app, &mut cancel);
            project(&state.session, app);
            if app.dirty {
                terminal
                    .draw(|frame| render::draw(frame, app))
                    .map_err(|error| error.to_string())?;
                app.dirty = false;
            }
            if app.quit {
                break;
            }
            if event::poll(TICK).map_err(|error| error.to_string())? {
                match event::read().map_err(|error| error.to_string())? {
                    Event::Key(key)
                        if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                    {
                        handle_key(state, app, &mut cancel, key);
                    }
                    Event::Paste(text) => {
                        app.input.insert_str(&text);
                        app.dirty = true;
                    }
                    Event::Resize(_, _) => app.dirty = true,
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    if let Some(cancel) = cancel {
        cancel.cancel();
    }
    let _ = term::leave(&mut terminal);
    outcome
}

fn drain_ui(state: &RuntimeState, app: &mut App, cancel: &mut Option<CancellationToken>) {
    while let Ok(event) = state.receiver.try_recv() {
        match event {
            UiEvent::TextDelta(text) => app.text_delta(&text),
            UiEvent::ReasoningDelta(text) => app.reasoning_delta(&text),
            UiEvent::Finished { error } => {
                app.running = false;
                *cancel = None;
                if let Some(error) = error {
                    if !app.streaming_text.is_empty() || !app.streaming_reasoning.is_empty() {
                        let text = std::mem::take(&mut app.streaming_text);
                        let reasoning = std::mem::take(&mut app.streaming_reasoning);
                        app.lines
                            .push(state::ChatLine::committed_assistant(text, reasoning));
                    }
                    if error.contains("cancelled") {
                        app.push_system("已中断");
                    } else {
                        app.push_error(format!("回合失败: {error}"));
                    }
                } else {
                    app.streaming_text.clear();
                    app.streaming_reasoning.clear();
                    app.notice = "回合完成".to_owned();
                }
                app.dirty = true;
            }
        }
    }
}

fn project(session: &SessionHandle, app: &mut App) {
    let snapshot = session.snapshot();
    for event in &snapshot.events {
        if event.seq.get() >= app.next_seq {
            app.apply_event(event);
        }
    }
}

fn handle_key(
    state: &RuntimeState,
    app: &mut App,
    cancel: &mut Option<CancellationToken>,
    key: KeyEvent,
) {
    app.dirty = true;
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') => {
                if let Some(token) = cancel {
                    token.cancel();
                }
                app.quit = true;
                return;
            }
            KeyCode::Char('l') => {
                app.clear_view();
                return;
            }
            KeyCode::Char('y') => {
                app.badge = app.badge.cycle();
                return;
            }
            _ => {}
        }
    }
    match key.code {
        KeyCode::BackTab => app.theme = Theme::next(app.theme),
        KeyCode::Enter if key.modifiers.contains(KeyModifiers::ALT) => app.input.insert_newline(),
        KeyCode::Enter => submit(state, app, cancel),
        KeyCode::Backspace => app.input.backspace(),
        KeyCode::Delete => app.input.delete(),
        KeyCode::Left => app.input.left(),
        KeyCode::Right => app.input.right(),
        KeyCode::Home => app.input.home(),
        KeyCode::End => app.input.end(),
        KeyCode::Up => app.history_prev(),
        KeyCode::Down => app.history_next(),
        KeyCode::PageUp => app.scroll_up(10),
        KeyCode::PageDown => app.scroll_down(10),
        KeyCode::Tab => complete(app),
        KeyCode::Esc => {
            if app.running {
                if let Some(token) = cancel {
                    token.cancel();
                    app.notice = "正在中断…".to_owned();
                }
            } else {
                app.input = InputState::default();
            }
        }
        KeyCode::Char(character)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            app.input.insert(character);
        }
        _ => {}
    }
}

fn complete(app: &mut App) {
    let Some(prefix) = command_prefix(&app.input.buffer) else {
        return;
    };
    let Some(command) = complete_commands(prefix).first().copied() else {
        return;
    };
    app.input.buffer = format!("/{} ", command.name);
    app.input.end();
}

fn submit(state: &RuntimeState, app: &mut App, cancel: &mut Option<CancellationToken>) {
    let text = app.input.buffer.clone();
    if text.trim().is_empty() {
        return;
    }
    if text.trim_start().starts_with('/') {
        app.input.take();
        app.remember(text.trim().to_owned());
        run_command(state, app, cancel, text.trim());
        return;
    }
    if app.running {
        app.push_system("当前任务仍在运行：/stop 中断后再发送");
        return;
    }
    app.input.take();
    submit_text(state, app, cancel, text);
}

fn submit_text(
    state: &RuntimeState,
    app: &mut App,
    cancel: &mut Option<CancellationToken>,
    text: String,
) {
    if app.running {
        app.push_system("当前任务仍在运行：/stop 中断后再发送");
        return;
    }
    app.remember(text.clone());
    app.running = true;
    app.notice = "模型运行中".to_owned();
    app.streaming_text.clear();
    app.streaming_reasoning.clear();
    app.scroll_back = 0;
    app.dirty = true;
    let token = CancellationToken::new();
    *cancel = Some(token.clone());
    spawn_turn(state, token, text, app.model.clone());
}

fn spawn_turn(state: &RuntimeState, signal: CancellationToken, text: String, model: String) {
    let adapter = Arc::clone(&state.adapter);
    let registry = Arc::clone(&state.surface.registry);
    let pipeline = Arc::clone(&state.surface.pipeline);
    let manager = Arc::clone(&state.surface.manager);
    let session = state.session.clone();
    let agent_id = state.agent_id.clone();
    let sender = state.sender.clone();
    let mut config = state.config.clone();
    config.model = model;
    state.rt.handle().spawn(async move {
        let root_id = agent_id.clone();
        let mut agent = Agent::new(AgentId::new(agent_id), session.clone());
        manager.set_agent_running(&root_id, true);
        let agent_loop = AgentLoop::new(
            adapter.as_ref(),
            registry.as_ref(),
            pipeline.as_ref(),
            config,
        );
        let signal = signal.clone();
        let mut result = agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": text})],
                json!({"kind": "user"}),
                signal.clone(),
            )
            .await;
        while result.is_ok() {
            let pending = has_pending_settlement(&session);
            if !manager.subtree_running(&root_id) && !pending {
                break;
            }
            if pending {
                result = agent_loop.continue_turn(&mut agent, signal.clone()).await;
            } else if manager
                .wait_for_subtree_settlement(&root_id, &signal)
                .await
                .is_err()
            {
                break;
            }
        }
        manager.set_agent_running(&root_id, false);
        let error = result.err().map(|error| error.to_string());
        let _ = sender.send(UiEvent::Finished { error });
    });
}

fn has_pending_settlement(session: &SessionHandle) -> bool {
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
                .and_then(serde_json::Value::as_str)
                == Some("subagent-settled")
    })
}

fn run_command(
    state: &RuntimeState,
    app: &mut App,
    cancel: &mut Option<CancellationToken>,
    text: &str,
) {
    let without_slash = text.trim_start_matches('/');
    let (name, argument) = without_slash
        .split_once(|character: char| character.is_whitespace())
        .map_or((without_slash, ""), |(name, argument)| {
            (name, argument.trim())
        });
    match name {
        "help" => {
            app.push_system(help_text());
        }
        "clear" => app.clear_view(),
        "new" => {
            app.clear_view();
            app.push_system("已开始新话题（会话 id 保持不变）");
        }
        "stop" => {
            if let Some(token) = cancel {
                token.cancel();
                app.notice = "正在中断…".to_owned();
            } else {
                app.push_system("当前没有正在运行的任务");
            }
        }
        "status" => {
            app.push_system(status_text(state, app));
        }
        "session" => {
            app.push_system(format!("会话: {}", app.session_id));
        }
        "model" => {
            if argument.is_empty() {
                app.push_system(format!("当前模型: {}\n可用: /model <id>", app.model));
            } else {
                app.model = argument.to_owned();
                app.push_system(format!("模型已切换为 {}", app.model));
            }
        }
        "mode" => {
            if argument.is_empty() {
                app.badge = app.badge.cycle();
            } else if let Some(badge) = state::Badge::parse(argument) {
                app.badge = badge;
            } else {
                app.push_error("用法: /mode auto|yolo|review");
            }
        }
        "theme" => {
            if argument.is_empty() {
                app.push_system(format!(
                    "主题: {}\n{}",
                    Theme::at(app.theme).name,
                    Theme::names().join(", ")
                ));
            } else if let Some(index) = Theme::find(argument) {
                app.theme = index;
            } else {
                app.push_error(format!("未知主题: {}", argument));
            }
        }
        "themes" => {
            app.push_system(format!(
                "主题: {}\n当前: {}",
                Theme::names().join(", "),
                Theme::at(app.theme).name
            ));
        }
        "quit" | "exit" => app.quit = true,
        other => app.push_error(format!("未知命令: /{other}（/help 查看帮助）")),
    }
}

fn status_text(state: &RuntimeState, app: &App) -> String {
    format!(
        "provider: {}\nmodel: {}\nsession: {}\nworkspace: {} @ {}\nrunning: {}\nusage: ctx {} / out {}\ncredential: {}",
        app.provider,
        app.model,
        app.session_id,
        app.workspace,
        app.branch.as_deref().unwrap_or("main"),
        if app.running { "yes" } else { "no" },
        app.usage.input,
        app.usage.output,
        state.credential,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_resume_model_and_prompt() {
        let parsed = parse_args(&[
            "--resume".to_owned(),
            "s1".to_owned(),
            "--model".to_owned(),
            "m".to_owned(),
            "hello".to_owned(),
            "world".to_owned(),
        ])
        .expect("parse");
        match parsed {
            Parsed::Run(options) => {
                assert_eq!(options.resume.as_deref(), Some("s1"));
                assert_eq!(options.model.as_deref(), Some("m"));
                assert_eq!(options.prompt.as_deref(), Some("hello world"));
            }
            Parsed::Exit(_) => panic!("expected run"),
        }
    }

    #[test]
    fn rejects_unknown_options() {
        assert!(parse_args(&["--nope".to_owned()]).is_err());
    }

    #[test]
    fn sanitizes_session_file_names() {
        assert_eq!(sanitize_id("session-1"), "session-1");
        assert_eq!(sanitize_id("a/b c"), "a-b-c");
        assert_eq!(sanitize_id(""), "session");
    }

    #[test]
    fn detects_pending_settlements() {
        let handle = SessionHandle::new(new_store("s", Path::new(".")));
        assert!(!has_pending_settlement(&handle));
        handle
            .append("turn/end", json!({"turn": 1}), None, Vec::new())
            .expect("turn end");
        handle
            .append(
                "user/message",
                json!({"source": {"kind": "subagent-settled"}, "content": []}),
                None,
                Vec::new(),
            )
            .expect("settlement");
        assert!(has_pending_settlement(&handle));
    }
}
