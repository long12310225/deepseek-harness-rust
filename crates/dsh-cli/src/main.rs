//! `dsh` launcher: headless profile for one task.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{AgentLoop, LoopConfig};
use dsh_fs::Fs;
use dsh_llm::LlmAdapter;
use dsh_llm_deepseek::{DeepSeekAdapter, DeepSeekConfig};
use dsh_llm_openai::{OpenAiAdapter, OpenAiConfig};
use dsh_session::{SessionHeader, SessionStore};
use dsh_system_prompt::SystemPromptBuilder;
use dsh_tools::{ToolPipeline, ToolRegistry};
use dsh_types::SessionId;
use serde_json::{Value, json};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

const VERSION: &str = "0.2.3-alpha.3";

const HELP: &str = "\
Usage: dsh [--profile] <name> [options] [app-args...]

dsh: boot a DeepSeek Harness profile.

Arguments:
  args                           task text for the booted profile

Options:
  -V, --version                  output the version number
  --profile <name>               the profile to boot
  --json                         emit newline-delimited JSON events
  --session-id <id>              resume or name a session
  --cwd <path>                   working directory
  --model <name>                 model id
  --provider <name>              provider route
  --help                         print this help
";

#[derive(Debug)]
struct Options {
    profile: String,
    json: bool,
    session_id: Option<String>,
    cwd: PathBuf,
    model: String,
    provider: String,
    task: Option<String>,
    add_dirs: Vec<PathBuf>,
}

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match runtime.block_on(run()) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    }
}

async fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let options = parse(&raw)?;
    if options.profile == "headless"
        && options
            .task
            .as_deref()
            .map(str::trim)
            .filter(|task| !task.is_empty())
            .is_none()
    {
        let message = "a task is required, for example: dsh --profile headless \"run the tests\"";
        if options.json {
            println!("{}", json!({"type": "error", "message": message}));
        } else {
            eprintln!("error: {message}");
        }
        std::process::exit(1);
    }
    match options.profile.as_str() {
        "headless" => run_headless(options).await,
        "sdk" | "sdk-minimal" => run_sdk().await,
        "web" | "desktop" | "tui" | "rescue" => Err(format!(
            "profile {} is not available in this build",
            options.profile
        )),
        other => Err(format!("unknown profile '{other}'")),
    }
}

fn parse(raw: &[String]) -> Result<Options, String> {
    if raw.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("{VERSION}");
        std::process::exit(0);
    }
    if raw.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{HELP}");
        std::process::exit(0);
    }
    let mut profile: Option<String> = None;
    let mut json = false;
    let mut session_id = None;
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut model = "deepseek-v4-flash".to_owned();
    let mut provider = "deepseek-official".to_owned();
    let mut task_parts = Vec::new();
    let mut add_dirs = Vec::new();
    let mut index = 0;
    while index < raw.len() {
        let arg = &raw[index];
        match arg.as_str() {
            "--profile" => {
                profile = Some(take_value(raw, &mut index, "--profile", "name")?.clone());
            }
            "--json" => json = true,
            "--session-id" => {
                session_id = Some(take_value(raw, &mut index, "--session-id", "id")?.clone());
            }
            "--cwd" => {
                cwd = PathBuf::from(take_value(raw, &mut index, "--cwd", "path")?);
            }
            "--model" => {
                model = take_value(raw, &mut index, "--model", "model")?.clone();
            }
            "--provider" => {
                provider = take_value(raw, &mut index, "--provider", "name")?.clone();
            }
            "--add-dir" => {
                add_dirs.push(PathBuf::from(take_value(
                    raw,
                    &mut index,
                    "--add-dir",
                    "dir",
                )?));
            }
            "--effort" => {
                take_value(raw, &mut index, "--effort", "level")?;
            }
            "--patch" => {
                take_value(raw, &mut index, "--patch", "path")?;
            }
            "--" => {
                task_parts.extend(raw.iter().skip(index + 1).cloned());
                break;
            }
            value if value.starts_with("--") => {
                return Err(format!("unknown option '{value}'"));
            }
            value if value.starts_with('-') && value.len() > 1 => {
                return Err(format!("unknown option '{value}'"));
            }
            value => {
                if profile.is_none() && is_profile(value) {
                    profile = Some(value.to_owned());
                } else {
                    task_parts.push(value.to_owned());
                }
            }
        }
        index += 1;
    }
    let task = if task_parts.is_empty() {
        let profile_name = profile.as_deref().unwrap_or("headless");
        if profile_name == "sdk" || profile_name == "sdk-minimal" {
            None
        } else {
            let mut stdin = String::new();
            if std::io::stdin().read_to_string(&mut stdin).is_ok() && !stdin.trim().is_empty() {
                Some(stdin.trim().to_owned())
            } else {
                None
            }
        }
    } else {
        Some(task_parts.join(" "))
    };
    let Some(task) = task else {
        return Ok(Options {
            profile: profile.unwrap_or_else(|| "headless".to_owned()),
            json,
            session_id,
            cwd,
            model,
            provider,
            task: None,
            add_dirs,
        });
    };
    Ok(Options {
        profile: profile.unwrap_or_else(|| "headless".to_owned()),
        json,
        session_id,
        cwd,
        model,
        provider,
        task: Some(task),
        add_dirs,
    })
}

fn is_profile(value: &str) -> bool {
    matches!(
        value,
        "headless" | "sdk" | "sdk-minimal" | "web" | "desktop" | "tui" | "rescue"
    )
}

async fn run_headless(options: Options) -> Result<(), String> {
    let task = options.task.expect("parsed task").trim().to_owned();
    let provider =
        if options.provider == "deepseek-official" && std::env::var("DEEPSEEK_API_KEY").is_err() {
            "openai-compatible".to_owned()
        } else {
            options.provider.clone()
        };
    let adapter = make_adapter(&provider)?;

    let session_id = options
        .session_id
        .clone()
        .unwrap_or_else(|| format!("session-{}", uuid::Uuid::new_v4()));
    let mut header = SessionHeader::new(
        SessionId::new(session_id.clone()),
        dsh_session::now_millis(),
    );
    header.cwd = Some(options.cwd.to_string_lossy().into_owned());
    let system = SystemPromptBuilder::new()
        .persona(&options.model)
        .environment(&options.cwd.to_string_lossy())
        .render();
    let mut fs = Fs::new(&options.cwd).map_err(|error| error.to_string())?;
    for dir in &options.add_dirs {
        fs = fs
            .with_writable_root(dir)
            .map_err(|error| error.to_string())?;
    }
    let mut registry = ToolRegistry::new();
    let jobs = Arc::new(dsh_jobs::JobRegistry::new());
    register_base_tools(&mut registry, fs, jobs, &options.cwd.join(".kilo/skills"))?;
    let pipeline = permission_pipeline();
    let mut config = LoopConfig::new(provider, options.model.clone());
    config.working_dir = options.cwd.clone();
    config.system = Some(system);
    let agent_loop = AgentLoop::new(adapter.as_ref(), &registry, &pipeline, config);
    let mut agent = Agent::new(
        AgentId::new(format!("agent-{session_id}")),
        SessionStore::new(header),
    );
    let result = agent_loop
        .run_turn(
            &mut agent,
            vec![json!({"type": "text", "text": task})],
            json!({"kind": "user"}),
            CancellationToken::new(),
        )
        .await;
    let artifact = agent.session.artifact();
    if options.json {
        emit_json(&session_id, &options.cwd, artifact);
    }
    match result {
        Ok(outcome) => {
            if !options.json {
                if let Some(text) = last_assistant_text(artifact) {
                    println!("{text}");
                }
            }
            let _ = outcome;
            Ok(())
        }
        Err(error) => {
            if options.json {
                println!("{}", json!({"type": "error", "message": error.to_string()}));
            }
            Err(error.to_string())
        }
    }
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

fn take_value<'a>(
    raw: &'a [String],
    index: &mut usize,
    flag: &str,
    placeholder: &str,
) -> Result<&'a String, String> {
    *index += 1;
    raw.get(*index)
        .ok_or_else(|| format!("option '{flag} <{placeholder}>' argument missing"))
}

fn make_adapter(provider: &str) -> Result<Box<dyn LlmAdapter>, String> {
    if provider == "deepseek-official" {
        Ok(Box::new(DeepSeekAdapter::new(
            DeepSeekConfig::from_env().map_err(|error| error.to_string())?,
        )))
    } else {
        let base_url = std::env::var("OPENAI_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1".to_owned());
        let api_key = std::env::var("OPENAI_API_KEY")
            .map_err(|_| "DEEPSEEK_API_KEY or OPENAI_API_KEY is required".to_owned())?;
        Ok(Box::new(OpenAiAdapter::new(OpenAiConfig {
            provider: provider.to_owned(),
            base_url,
            api_key,
            max_tokens: 256_000,
            headers: Vec::new(),
        })))
    }
}

struct SdkState {
    provider: String,
    model: String,
    cwd: PathBuf,
    agent: Option<Agent>,
}

async fn run_sdk() -> Result<(), String> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    let mut state: Option<SdkState> = None;
    while let Some(line) = lines.next_line().await.map_err(|error| error.to_string())? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = value.get("id").cloned() else {
            continue;
        };
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        let response = match method {
            "initialize" => {
                let provider = params
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("deepseek-official")
                    .to_owned();
                let model = params
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("deepseek-v4-flash")
                    .to_owned();
                let cwd = params
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    });
                state = Some(SdkState {
                    provider,
                    model,
                    cwd,
                    agent: None,
                });
                json!({"jsonrpc": "2.0", "id": id, "result": {"serverInfo": {"name": "deepseek-harness-sdk-runtime", "version": "0.0.1"}}})
            }
            "session/prompt" => match state.as_mut() {
                None => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "not initialized"}})
                }
                Some(current) => {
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
                    if current.agent.is_none() {
                        let mut header = SessionHeader::new(
                            SessionId::new(session_id.clone()),
                            dsh_session::now_millis(),
                        );
                        header.cwd = Some(current.cwd.to_string_lossy().into_owned());
                        let mut agent = Agent::new(
                            AgentId::new(format!("agent-{session_id}")),
                            SessionStore::new(header),
                        );
                        let _ = agent.session.append(
                            "permission/preset",
                            json!({"preset": "workspace-write"}),
                            None,
                            Vec::new(),
                        );
                        let _ = agent.session.append(
                            "sandbox/mode",
                            json!({"mode": "workspace-write"}),
                            None,
                            Vec::new(),
                        );
                        let _ = agent.session.append(
                            "approval/policy",
                            json!({"policy": "ask"}),
                            None,
                            Vec::new(),
                        );
                        current.agent = Some(agent);
                    }
                    let agent = current.agent.as_mut().expect("agent");
                    let start = agent.session.artifact().events.len();
                    write_frame(
                        &mut stdout,
                        &json!({"jsonrpc": "2.0", "method": "session.status", "params": {"sessionId": session_id, "status": "running"}}),
                    )
                    .await?;
                    let adapter = make_adapter(&current.provider)?;
                    let fs = Fs::new(&current.cwd).map_err(|error| error.to_string())?;
                    let mut registry = ToolRegistry::new();
                    let jobs = Arc::new(dsh_jobs::JobRegistry::new());
                    register_base_tools(
                        &mut registry,
                        fs,
                        jobs,
                        &current.cwd.join(".kilo/skills"),
                    )?;
                    let pipeline = permission_pipeline();
                    let system = SystemPromptBuilder::new()
                        .persona(&current.model)
                        .environment(&current.cwd.to_string_lossy())
                        .render();
                    let mut config =
                        LoopConfig::new(current.provider.clone(), current.model.clone());
                    config.system = Some(system);
                    config.working_dir = current.cwd.clone();
                    let agent_loop = AgentLoop::new(adapter.as_ref(), &registry, &pipeline, config);
                    let result = agent_loop
                        .run_turn(
                            &mut *agent,
                            content,
                            json!({"kind": "user"}),
                            CancellationToken::new(),
                        )
                        .await;
                    for event in &agent.session.artifact().events[start..] {
                        write_frame(
                            &mut stdout,
                            &json!({"jsonrpc": "2.0", "method": "session.event", "params": {"sessionId": session_id, "event": session_event_json(event)}}),
                        )
                        .await?;
                    }
                    let _ = write_frame(
                        &mut stdout,
                        &json!({"jsonrpc": "2.0", "method": "session.status", "params": {"sessionId": session_id, "status": "idle"}}),
                    )
                    .await;
                    match result {
                        Ok(outcome) => {
                            json!({"jsonrpc": "2.0", "id": id, "result": {"messageId": outcome.user_message_id}})
                        }
                        Err(error) => {
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": error.to_string()}})
                        }
                    }
                }
            },
            "session/wait" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            "shutdown" => {
                let frame = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                write_frame(&mut stdout, &frame).await?;
                return Ok(());
            }
            other => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("unknown method {other}")}})
            }
        };
        write_frame(&mut stdout, &response).await?;
    }
    Ok(())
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

fn register_base_tools(
    registry: &mut ToolRegistry,
    fs: Fs,
    jobs: Arc<dsh_jobs::JobRegistry>,
    skills_root: &std::path::Path,
) -> Result<(), String> {
    dsh_fs::register_tools(registry, Arc::new(fs))?;
    dsh_shell::register_tools_with_jobs(
        registry,
        dsh_shell::ShellConfig::default(),
        Some(jobs.clone()),
    )?;
    registry.register(Arc::new(dsh_jobs::JobOutputTool::new(jobs.clone())))?;
    registry.register(Arc::new(dsh_jobs::JobKillTool::new(jobs)))?;
    let skills = dsh_skill::SkillRegistry::discover(skills_root);
    registry.register(Arc::new(dsh_skill::SkillTool::new(skills)))?;
    registry.register(Arc::new(dsh_tools::TodoWriteTool::new()))?;
    dsh_web::register_tools(registry, dsh_web::FetchConfig::default(), None)?;
    Ok(())
}

fn permission_pipeline() -> ToolPipeline {
    let mut pipeline = ToolPipeline::default();
    let guard: Arc<dyn dsh_tools::ToolGuard> = Arc::new(dsh_permissions::PermissionGuard::new(
        dsh_permissions::PermissionPolicy::new(dsh_permissions::PermissionMode::from_env()),
    ));
    pipeline.guards.push(guard);
    pipeline
}
