//! Live in-process Sessions whose prompts run one turn through a host runner.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, Mutex};

use dsh_session::{
    SessionArtifact, SessionEvent, SessionHandle, SessionHeader, SessionPersist, SessionStore,
};
use dsh_types::SessionId;
use dsh_web::{
    CreateSessionRequest, CreatedSession, EventHub, PromptRequest, RenamedSession,
    SESSION_TITLE_MAX_BYTES, SessionFailure, SessionSource, SessionSummary,
    normalize_session_title, summary_of,
};
use serde_json::{Map, Value, json};

/// One configured turn executor behind a live Session source.
pub trait TurnRunner: Send + Sync {
    /// Publish later appended events onto the host's hub.
    fn attach(&self, hub: Arc<EventHub>);
    /// Run one turn for `handle` in the background, publishing as it appends.
    fn spawn(&self, handle: SessionHandle, cursor: u64, input: Vec<Value>, source: Value);
    /// Run a turn for a user message that is already in `handle`'s log
    /// (schedule delivery). The default ignores the wakeup so a fixture runner
    /// without continuation support keeps its current behavior.
    fn spawn_continuation(&self, _handle: SessionHandle, _cursor: u64) {}
    /// Cancel the running turn for one Session, if any.
    fn cancel(&self, _session_id: &str) {}
}

/// Live Sessions served by one fixture host.
pub struct LiveSessions {
    sessions: Mutex<HashMap<String, SessionHandle>>,
    runner: Option<Arc<dyn TurnRunner>>,
    hub: Mutex<Option<Arc<dsh_web::EventHub>>>,
    directory: Option<Arc<dsh_web::SessionDirectory>>,
}

fn write_atomic(path: &std::path::Path, text: &str) -> Result<(), String> {
    let temporary = path.with_extension("jsonl.tmp");
    std::fs::write(&temporary, text)
        .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("cannot replace {}: {error}", path.display()))
}

fn append_line(path: &std::path::Path, line: &str) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|error| format!("cannot append {}: {error}", path.display()))?;
    file.write_all(line.as_bytes())
        .map_err(|error| format!("cannot append {}: {error}", path.display()))
}

fn project_key(cwd: &str) -> String {
    let mut readable = String::new();
    let mut separator_run = false;
    for unit in cwd.encode_utf16() {
        let character = char::from_u32(u32::from(unit)).unwrap_or('?');
        if matches!(character, '/' | '\\' | ':') {
            if !separator_run {
                readable.push('-');
            }
            separator_run = true;
        } else if character != '~'
            && (character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
        {
            readable.push(character);
            separator_run = false;
        } else {
            readable.push_str(&format!("~{unit:04X}"));
            separator_run = false;
        }
    }
    let slug = readable.trim_start_matches('-');
    let slug = if slug.is_empty() { "root" } else { slug };
    format!("--{}--", &slug[..slug.len().min(251)])
}

fn encode_session_segment(raw: &str) -> String {
    if raw == "." {
        return "~002E".to_owned();
    }
    if raw == ".." {
        return "~002E~002E".to_owned();
    }
    let mut encoded = String::new();
    for character in raw.chars() {
        if character != '~'
            && (character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
        {
            encoded.push(character);
        } else {
            let mut units = [0_u16; 2];
            for unit in character.encode_utf16(&mut units) {
                encoded.push_str(&format!("~{unit:04X}"));
            }
        }
    }
    encoded
}

/// Append-only mirror of one Session log on disk.
#[derive(Debug)]
struct DirectoryPersist {
    root: std::path::PathBuf,
    session_id: String,
    initialized: Mutex<bool>,
}

impl DirectoryPersist {
    fn new(root: std::path::PathBuf, session_id: String, initialized: bool) -> Self {
        Self {
            root,
            session_id,
            initialized: Mutex::new(initialized),
        }
    }

    fn path(&self) -> std::path::PathBuf {
        self.root.join(format!("{}.jsonl", self.session_id))
    }

    /// The official `session-persistence-jsonl` project path used by the
    /// sidecar. The flat path above remains the Rust host's catalog; the
    /// `rust` root keeps these raw mirrors away from the official app's
    /// `.jsonl.zstd` artifacts under the same sessions directory.
    fn official_path(&self, header: &SessionHeader) -> std::path::PathBuf {
        let project = header
            .cwd
            .as_deref()
            .map_or_else(|| "_no-cwd".to_owned(), project_key);
        self.root
            .join("rust")
            .join(project)
            .join(encode_session_segment(&self.session_id))
            .join("session.v4.jsonl")
    }

    /// The pre-split project path under the sessions root. `dsh-remote` scans
    /// `$DSH_HOME/sessions/<project>/<session>/session.<format>.jsonl` to
    /// recover a Session cwd, so keep a compatibility copy even though the
    /// sidecar reads `rust/`.
    fn compat_path(&self, header: &SessionHeader) -> std::path::PathBuf {
        let project = header
            .cwd
            .as_deref()
            .map_or_else(|| "_no-cwd".to_owned(), project_key);
        self.root
            .join(project)
            .join(encode_session_segment(&self.session_id))
            .join("session.v4.jsonl")
    }

    fn write_full(&self, artifact: &SessionArtifact) {
        let flat = self.path();
        let mirrors = [
            self.official_path(&artifact.header),
            self.compat_path(&artifact.header),
        ];
        let write = || -> Result<(), String> {
            std::fs::create_dir_all(&self.root)
                .map_err(|error| format!("cannot create {}: {error}", self.root.display()))?;
            let text = artifact
                .write_jsonl_v4()
                .map_err(|error| format!("cannot serialize {}: {error}", flat.display()))?;
            write_atomic(&flat, &text)?;
            if !artifact.events.is_empty() {
                for mirror in &mirrors {
                    if let Some(parent) = mirror.parent() {
                        std::fs::create_dir_all(parent).map_err(|error| {
                            format!("cannot create {}: {error}", parent.display())
                        })?;
                    }
                    write_atomic(mirror, &text)?;
                }
            }
            *self
                .initialized
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            Ok(())
        };
        if let Err(error) = write() {
            eprintln!("[sessions] {error}");
        }
    }
}

/// Remove the host's old empty official mirrors: a project session whose
/// `session.v4.jsonl` and flat catalog both contain only the header. Those were
/// written before the official mirror was deferred until the first event and
/// made the sidecar list the same new Session twice. Sidecar-owned empty
/// Sessions have no flat catalog and are kept.
/// Rewrite older Rust-loop logs that wrote `tool/result` without the
/// preceding `tool/call`. The sidecar's session format rejects those as a
/// non-exact `TOOL_NOT_STARTED` repair, so the session list reports them
/// corrupt. There is no safe sequence renumbering for an existing log; replace
/// the unpaired result with the exact not-started repair the format accepts.
fn repair_legacy_tool_lifecycles(root: &std::path::Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_session = path
                .file_name()
                .is_some_and(|name| name == "session.v4.jsonl")
                || (path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                    && path.parent() == Some(root));
            if !is_session {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut changed = false;
            let mut started = std::collections::BTreeSet::new();
            let mut lines = Vec::new();
            for line in text.lines() {
                let Ok(mut event) = serde_json::from_str::<Value>(line) else {
                    lines.push(line.to_owned());
                    continue;
                };
                match event.get("type").and_then(Value::as_str) {
                    Some("tool/call") => {
                        if let Some(id) = event
                            .get("data")
                            .and_then(|data| data.get("callId"))
                            .and_then(Value::as_str)
                        {
                            started.insert(id.to_owned());
                        }
                    }
                    Some("tool/result") => {
                        let call_id = event
                            .pointer("/data/message/toolCallId")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if let Some(call_id) = call_id
                            && !started.remove(&call_id)
                        {
                            let seq = event.get("seq").and_then(Value::as_u64).unwrap_or(0);
                            if let Some(event_object) = event.as_object_mut() {
                                event_object.remove("sourceEventSeqs");
                                if let Some(data) =
                                    event_object.get_mut("data").and_then(Value::as_object_mut)
                                {
                                    if let Some(message) =
                                        data.get_mut("message").and_then(Value::as_object_mut)
                                    {
                                        message.insert(
                                            "id".to_owned(),
                                            Value::String(format!(
                                                "interrupted-tool-result-{call_id}-{seq}"
                                            )),
                                        );
                                        message.insert("isError".to_owned(), Value::Bool(true));
                                        message.insert(
                                                "content".to_owned(),
                                                json!([{
                                                    "type": "text",
                                                    "text": "The tool call was interrupted before the Harness recorded it as started. Retry it if it is still needed."
                                                }]),
                                            );
                                    }
                                    data.insert(
                                        "error".to_owned(),
                                        json!({
                                            "name": "ToolNotStartedError",
                                            "code": "TOOL_NOT_STARTED",
                                        }),
                                    );
                                }
                            }
                            changed = true;
                        }
                    }
                    _ => {}
                }
                lines.push(event.to_string());
            }
            if changed {
                let mut output = lines.join("\n");
                output.push('\n');
                let _ = std::fs::write(&path, output);
            }
        }
    }
}

/// Strip surface metadata that the V4 format forbids on log-only events.
///
/// The agent loop used to record `tool/call` with `sourceEventSeqs`; the
/// sidecar's validator then refused the whole log with `session event
/// "tool/call" is not surface-eligible and cannot carry sourceEventSeqs`.
/// Repair the flat catalog and every official mirror before the sidecar reads
/// them.
fn repair_ineligible_surface_metadata(root: &std::path::Path) {
    const SURFACE: [&str; 5] = [
        "system/message",
        "developer/message",
        "user/message",
        "assistant/message",
        "tool/result",
    ];
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_session = path
                .file_name()
                .is_some_and(|name| name == "session.v4.jsonl")
                || (path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                    && path.parent() == Some(root));
            if !is_session {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut changed = false;
            let mut lines = Vec::new();
            for line in text.lines() {
                let Ok(mut value) = serde_json::from_str::<Value>(line) else {
                    lines.push(line.to_owned());
                    continue;
                };
                let Some(object) = value.as_object_mut() else {
                    lines.push(line.to_owned());
                    continue;
                };
                let Some(event_type) = object
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    lines.push(line.to_owned());
                    continue;
                };
                let mut line_changed = false;
                if !SURFACE.contains(&event_type.as_str()) {
                    if object.remove("sourceEventSeqs").is_some() {
                        line_changed = true;
                    }
                    if object.remove("surfaceOp").is_some() {
                        line_changed = true;
                    }
                }
                if event_type == "assistant/message" && object.remove("sourceEventSeqs").is_some() {
                    line_changed = true;
                }
                if line_changed {
                    changed = true;
                    lines.push(value.to_string());
                } else {
                    lines.push(line.to_owned());
                }
            }
            if changed {
                let mut output = lines.join("\n");
                output.push('\n');
                let _ = std::fs::write(&path, output);
            }
        }
    }
}

/// Drop advertised tool calls that an aborted step never started.
///
/// The agent loop used to end an aborted step after streaming an assistant
/// message with tool calls, without recording `tool/call` or `tool/result`.
/// The V4 validator then rejected the whole Session with `step/end leaves
/// unresolved tool call`. Calls that did start keep their recorded lifecycle;
/// only calls with neither a call nor a result are removed from the message.
fn repair_unstarted_tool_calls(root: &std::path::Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_session = path
                .file_name()
                .is_some_and(|name| name == "session.v4.jsonl")
                || (path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                    && path.parent() == Some(root));
            if !is_session {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let original: Vec<String> = text.lines().map(str::to_owned).collect();
            let mut parsed: Vec<Option<Value>> = original
                .iter()
                .map(|line| serde_json::from_str::<Value>(line).ok())
                .collect();
            let mut changed = false;
            for index in 0..parsed.len() {
                let Some(Value::Object(event)) = parsed[index].as_ref() else {
                    continue;
                };
                if event.get("type").and_then(Value::as_str) != Some("assistant/message") {
                    continue;
                }
                let Some(data) = event.get("data").and_then(Value::as_object) else {
                    continue;
                };
                let Some(message) = data.get("message").and_then(Value::as_object) else {
                    continue;
                };
                let Some(content) = message.get("content").and_then(Value::as_array) else {
                    continue;
                };
                let advertised: Vec<String> = content
                    .iter()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool-call"))
                    .filter_map(|block| block.get("id").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect();
                if advertised.is_empty() {
                    continue;
                }
                let step_end = (index + 1..parsed.len()).find(|later| {
                    parsed[*later]
                        .as_ref()
                        .and_then(|event| event.get("type"))
                        .and_then(Value::as_str)
                        == Some("step/end")
                });
                let Some(step_end) = step_end else {
                    continue;
                };
                let mut calls = HashSet::new();
                let mut results = HashSet::new();
                for later in &parsed[index + 1..step_end] {
                    let Some(Value::Object(event)) = later else {
                        continue;
                    };
                    let Some(data) = event.get("data").and_then(Value::as_object) else {
                        continue;
                    };
                    match event.get("type").and_then(Value::as_str) {
                        Some("tool/call") => {
                            if let Some(id) = data.get("callId").and_then(Value::as_str) {
                                calls.insert(id.to_owned());
                            }
                        }
                        Some("tool/result") => {
                            if let Some(id) = data
                                .get("message")
                                .and_then(Value::as_object)
                                .and_then(|message| message.get("toolCallId"))
                                .and_then(Value::as_str)
                            {
                                results.insert(id.to_owned());
                            }
                        }
                        _ => {}
                    }
                }
                let unstarted: HashSet<&str> = advertised
                    .iter()
                    .map(String::as_str)
                    .filter(|id| !calls.contains(*id) && !results.contains(*id))
                    .collect();
                if unstarted.is_empty() {
                    continue;
                }
                let Some(Value::Object(event)) = parsed[index].as_mut() else {
                    continue;
                };
                let Some(Value::Object(data)) = event.get_mut("data") else {
                    continue;
                };
                let Some(Value::Object(message)) = data.get_mut("message") else {
                    continue;
                };
                let Some(Value::Array(content)) = message.get_mut("content") else {
                    continue;
                };
                let before = content.len();
                content.retain(|block| {
                    block.get("type").and_then(Value::as_str) != Some("tool-call")
                        || block
                            .get("id")
                            .and_then(Value::as_str)
                            .is_none_or(|id| !unstarted.contains(id))
                });
                if content.len() == before {
                    continue;
                }
                if content.is_empty() {
                    content.push(json!({
                        "type": "text",
                        "text": "The tool call was interrupted before the Harness recorded it as started. Retry it if it is still needed.",
                    }));
                }
                changed = true;
            }
            if changed {
                let mut output = parsed
                    .iter()
                    .zip(original.iter())
                    .map(|(value, line)| {
                        value
                            .as_ref()
                            .map_or_else(|| line.clone(), ToString::to_string)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                output.push('\n');
                let _ = std::fs::write(&path, output);
            }
        }
    }
}

/// Best-effort repair of one sessions root before a sidecar reads it.
///
/// The desktop starts the plugin sidecar before it opens `LiveSessions`, so the
/// supervisor calls this first; `LiveSessions::persistent` calls it again for
/// other hosts. Every step is idempotent.
pub fn repair_session_store(root: &std::path::Path) {
    let _ = std::fs::create_dir_all(root);
    remove_legacy_empty_mirrors(root);
    repair_legacy_tool_lifecycles(root);
    repair_ineligible_surface_metadata(root);
    repair_unstarted_tool_calls(root);
    backfill_official_mirrors(root);
}

/// Copy root-level flat Session catalogs into both project layouts when a
/// mirror is missing or truncated.
///
/// The sidecar reads `$DSH_HOME/sessions/rust`, while plugins such as
/// `dsh-remote` scan the pre-split `$DSH_HOME/sessions/<project>/<session>`
/// layout for a Session cwd. Deriving both from the flat catalog is safe for
/// the official app's own `.jsonl.zstd` projects because only the Rust host's
/// root-level raw `.jsonl` catalogs are read.
fn backfill_official_mirrors(root: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.parent() != Some(root)
            || path.extension().and_then(|extension| extension.to_str()) != Some("jsonl")
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(artifact) = SessionArtifact::read_jsonl(&text) else {
            continue;
        };
        if artifact.events.is_empty() {
            continue;
        }
        let session_id = artifact.header.id.to_string();
        let persist = DirectoryPersist::new(root.to_path_buf(), session_id, true);
        for mirror in [
            persist.official_path(&artifact.header),
            persist.compat_path(&artifact.header),
        ] {
            if let Ok(metadata) = std::fs::metadata(&mirror)
                && metadata.len() >= text.len() as u64
            {
                continue;
            }
            let Some(parent) = mirror.parent() else {
                continue;
            };
            if let Err(error) = std::fs::create_dir_all(parent) {
                eprintln!("[sessions] cannot create {}: {error}", parent.display());
                continue;
            }
            match artifact.write_jsonl_v4() {
                Ok(text) => {
                    if let Err(error) = write_atomic(&mirror, &text) {
                        eprintln!("[sessions] {error}");
                    }
                }
                Err(error) => {
                    eprintln!("[sessions] cannot serialize {}: {error}", mirror.display());
                }
            }
        }
    }
}

fn remove_legacy_empty_mirrors(root: &std::path::Path) {
    let Ok(projects) = std::fs::read_dir(root) else {
        return;
    };
    for project in projects.flatten() {
        if !project
            .file_type()
            .map(|kind| kind.is_dir())
            .unwrap_or(false)
        {
            continue;
        }
        let project_path = project.path();
        let Ok(sessions) = std::fs::read_dir(&project_path) else {
            continue;
        };
        for session in sessions.flatten() {
            if !session
                .file_type()
                .map(|kind| kind.is_dir())
                .unwrap_or(false)
            {
                continue;
            }
            let official = session.path().join("session.v4.jsonl");
            let Some(id) = header_only_session_id(&official) else {
                continue;
            };
            let flat = root.join(format!("{id}.jsonl"));
            if header_only_session_id(&flat).is_some() {
                let _ = std::fs::remove_dir_all(session.path());
            }
        }
        let _ = std::fs::remove_dir(&project_path);
    }
}

fn header_only_session_id(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    if text.lines().count() != 1 {
        return None;
    }
    let value: Value = serde_json::from_str(text.lines().next()?).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    value.get("id").and_then(Value::as_str).map(str::to_owned)
}

impl SessionPersist for DirectoryPersist {
    fn append(&self, header: &SessionHeader, event: &SessionEvent) {
        let path = self.path();
        let initialized = self
            .initialized
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*initialized || !path.is_file() {
            let artifact = SessionArtifact {
                header: header.clone(),
                inherited_event_count: None,
                events: vec![event.clone()],
            };
            drop(initialized);
            self.write_full(&artifact);
            return;
        }
        let mirrors = [self.official_path(header), self.compat_path(header)];
        let mut line = event.json_row().to_string();
        line.push('\n');
        let write = || -> Result<(), String> {
            append_line(&path, &line)?;
            for mirror in &mirrors {
                if let Some(parent) = mirror.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
                }
            }
            let text = if mirrors.iter().all(|mirror| mirror.is_file()) {
                None
            } else {
                Some(
                    std::fs::read_to_string(&path)
                        .map_err(|error| format!("cannot read {}: {error}", path.display()))?,
                )
            };
            for mirror in &mirrors {
                match &text {
                    Some(text) if !mirror.is_file() => write_atomic(mirror, text)?,
                    _ => append_line(mirror, &line)?,
                }
            }
            Ok(())
        };
        if let Err(error) = write() {
            eprintln!("[sessions] {error}");
        }
    }

    fn replace(&self, artifact: &SessionArtifact) {
        self.write_full(artifact);
    }
}

impl std::fmt::Debug for LiveSessions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveSessions")
            .finish_non_exhaustive()
    }
}

impl LiveSessions {
    /// Build the source and create the seeded Session, when one is requested.
    ///
    /// # Errors
    ///
    /// Returns the diagnostic when the seeded Session cannot be opened.
    pub fn new(runner: Option<Arc<dyn TurnRunner>>, seed: Option<&str>) -> Result<Self, String> {
        Self::build(runner, seed, None)
    }

    /// Build the source with session logs persisted under `root`.
    ///
    /// # Errors
    ///
    /// Returns the diagnostic when the directory cannot be opened or the seeded
    /// Session cannot be written.
    pub fn persistent(
        runner: Option<Arc<dyn TurnRunner>>,
        seed: Option<&str>,
        root: impl Into<std::path::PathBuf>,
    ) -> Result<Self, String> {
        let root = root.into();
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("cannot create {}: {error}", root.display()))?;
        repair_session_store(&root);
        let directory = dsh_web::SessionDirectory::open(&root)
            .map_err(|error| format!("cannot open session directory: {}", error.message))?;
        Self::build(runner, seed, Some(Arc::new(directory)))
    }

    fn build(
        runner: Option<Arc<dyn TurnRunner>>,
        seed: Option<&str>,
        directory: Option<Arc<dsh_web::SessionDirectory>>,
    ) -> Result<Self, String> {
        let source = Self {
            sessions: Mutex::new(HashMap::new()),
            runner,
            hub: Mutex::new(None),
            directory,
        };
        if let Some(session_id) = seed {
            let handle = source.handle(session_id);
            handle
                .append_user_message(
                    format!("seed-{session_id}"),
                    vec![json!({ "type": "text", "text": "seeded prompt" })],
                    json!({ "kind": "user" }),
                )
                .map_err(|error| format!("cannot seed session {session_id}: {error}"))?;
        }
        Ok(source)
    }

    /// Wrap a store with this source's persistence sink, when configured.
    fn persisted(
        &self,
        session_id: &str,
        store: SessionStore,
        existed_on_disk: bool,
    ) -> SessionHandle {
        match &self.directory {
            Some(directory) => SessionHandle::with_persist(
                store,
                Arc::new(DirectoryPersist::new(
                    directory.root().to_path_buf(),
                    session_id.to_owned(),
                    existed_on_disk,
                )),
            ),
            None => SessionHandle::new(store),
        }
    }

    /// Load a persisted Session log into memory, if the directory has one.
    fn load(&self, session_id: &str) -> Option<SessionHandle> {
        let directory = self.directory.as_ref()?;
        let artifact = directory.artifact(session_id).ok()?;
        Some(self.persisted(session_id, SessionStore::from_artifact(artifact), true))
    }

    /// Publish later appended events on the host's hub.
    pub fn attach(&self, hub: Arc<dsh_web::EventHub>) {
        *self
            .hub
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&hub));
        if let Some(runner) = &self.runner {
            runner.attach(hub);
        }
    }

    /// Publish one direct append so open follow streams see knobs written
    /// outside a turn (permissions, model selection, schedule delivery).
    fn publish(&self, session_id: &str, event: &dsh_session::SessionEvent) {
        let hub = self
            .hub
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(hub) = hub {
            hub.publish(dsh_web::SessionEventNotice {
                session_id: session_id.to_owned(),
                event: event.clone(),
            });
        }
    }

    /// Whether this host currently owns the Session identity.
    #[must_use]
    pub fn contains(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id)
    }

    /// Append one `schedule` user message and wake the runner from the existing
    /// log entry. Returns the message identity and target Session.
    ///
    /// # Errors
    ///
    /// Returns the unknown-Session failure for an identity this host does not
    /// own, or the append diagnostic.
    pub fn deliver_schedule(
        &self,
        session_id: &str,
        text: String,
    ) -> Result<(String, String), SessionFailure> {
        let handle = self.existing(session_id)?;
        let cursor = cursor_of(&handle);
        let message_id = format!("schedule-{}", uuid::Uuid::new_v4());
        let event = handle
            .append_user_message(
                message_id.clone(),
                vec![json!({ "type": "text", "text": text })],
                json!({ "kind": "schedule" }),
            )
            .map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot append the schedule reminder: {error}"),
                    json!({}),
                )
            })?;
        self.publish(session_id, &event);
        if let Some(runner) = &self.runner {
            runner.spawn_continuation(handle, cursor);
        }
        Ok((message_id, session_id.to_owned()))
    }

    /// The handle for one Session, created when the host has not opened it yet.
    fn handle(&self, session_id: &str) -> SessionHandle {
        if let Some(handle) = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
        {
            return handle;
        }
        let (handle, existed) = match self.load(session_id) {
            Some(handle) => (handle, true),
            None => {
                let mut header =
                    SessionHeader::new(SessionId::new(session_id), dsh_session::now_millis());
                header.cwd = std::env::current_dir()
                    .ok()
                    .map(|cwd| cwd.to_string_lossy().into_owned());
                (
                    self.persisted(session_id, SessionStore::new(header), false),
                    false,
                )
            }
        };
        if !existed {
            handle.persist_current();
        }
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions
            .entry(session_id.to_owned())
            .or_insert(handle)
            .clone()
    }

    /// Existing handle (loading from disk when needed), or the oracle's
    /// conflict failure for an unknown Session.
    fn existing(&self, session_id: &str) -> Result<SessionHandle, SessionFailure> {
        if let Some(handle) = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
        {
            return Ok(handle);
        }
        if let Some(handle) = self.load(session_id) {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Ok(sessions
                .entry(session_id.to_owned())
                .or_insert(handle)
                .clone());
        }
        Err(SessionFailure::new(
            "session/conflict",
            format!("session {session_id:?} has no readable log"),
            json!({ "sessionId": session_id }),
        ))
    }
}

/// Prompt content parts as the durable `user/message` blocks.
fn content_blocks(content: &[Value]) -> Result<Vec<Value>, SessionFailure> {
    let mut blocks = Vec::with_capacity(content.len());
    for part in content {
        let Some(object) = part.as_object() else {
            return Err(SessionFailure::new(
                "session/attachment-invalid",
                "prompt content parts must be objects",
                json!({ "reason": "content part is not an object" }),
            ));
        };
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "text" => {
                let text = object
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                blocks.push(json!({ "type": "text", "text": text }));
            }
            "image" => {
                let mut block = Map::new();
                block.insert("type".to_owned(), Value::String("image".to_owned()));
                block.insert(
                    "mediaType".to_owned(),
                    Value::String(
                        object
                            .get("mediaType")
                            .and_then(Value::as_str)
                            .unwrap_or("application/octet-stream")
                            .to_owned(),
                    ),
                );
                block.insert(
                    "data".to_owned(),
                    Value::String(
                        object
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    ),
                );
                blocks.push(Value::Object(block));
            }
            "file" => {
                let Some(attachment) = object.get("attachment").filter(|value| value.is_object())
                else {
                    return Err(SessionFailure::new(
                        "session/attachment-invalid",
                        "file content parts must carry a resolved attachment",
                        json!({ "reason": "file attachment is not resolved" }),
                    ));
                };
                blocks.push(json!({ "type": "file", "attachment": attachment }));
            }
            other => {
                return Err(SessionFailure::new(
                    "session/attachment-invalid",
                    format!("unsupported prompt content part {other:?}"),
                    json!({ "reason": "unsupported content part" }),
                ));
            }
        }
    }
    Ok(blocks)
}

impl SessionSource for LiveSessions {
    fn list(&self) -> Result<Vec<SessionSummary>, SessionFailure> {
        let handles: Vec<SessionHandle> = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions.values().cloned().collect()
        };
        let mut summaries: Vec<SessionSummary> = handles
            .iter()
            .map(|handle| {
                let mut summary = summary_of(&handle.snapshot());
                summary.agent_available = true;
                summary
            })
            .collect();
        if let Some(directory) = &self.directory {
            // The index is rebuilt from the logs, so a Session written by a
            // previous host lifetime appears here without loading its events.
            if directory.refresh().is_ok()
                && let Ok(persisted) = directory.list()
            {
                let live: HashSet<String> = summaries
                    .iter()
                    .map(|summary| summary.session_id.clone())
                    .collect();
                for mut summary in persisted {
                    if live.contains(summary.session_id.as_str()) {
                        continue;
                    }
                    summary.agent_available = true;
                    summaries.push(summary);
                }
            }
        }
        summaries.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        Ok(summaries)
    }

    fn artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure> {
        Ok(self.existing(session_id)?.snapshot())
    }

    fn flush(&self, session_id: &str) -> Result<(), SessionFailure> {
        // The live log is already in memory and mirrored on append, but an
        // unknown Session still fails here exactly as the oracle's pre-read
        // flush does.
        self.existing(session_id)?;
        if let Some(directory) = &self.directory
            && let Err(error) = directory.refresh()
        {
            eprintln!("[sessions] refresh: {}", error.message);
        }
        Ok(())
    }

    fn prompt(
        &self,
        request: &PromptRequest,
    ) -> Result<Option<dsh_session::SessionEvent>, SessionFailure> {
        let input = content_blocks(&request.content)?;
        let handle = self.handle(&request.session_id);
        let source = json!({ "kind": "user", "rpcId": request.request_id });
        match &self.runner {
            Some(runner) => {
                let cursor = cursor_of(&handle);
                runner.spawn(handle, cursor, input, source);
                Ok(None)
            }
            None => {
                let event = handle
                    .append_user_message(request.request_id.clone(), input, source)
                    .map_err(|error| {
                        SessionFailure::new(
                            "gateway/internal",
                            format!("cannot append the prompt: {error}"),
                            json!({}),
                        )
                    })?;
                self.publish(&request.session_id, &event);
                Ok(Some(event))
            }
        }
    }

    fn select_model(&self, session_id: &str, selection: &Value) -> Result<(), SessionFailure> {
        let handle = self.existing(session_id)?;
        let event = handle
            .append("model/selection", selection.clone(), None, Vec::new())
            .map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot append model/selection: {error}"),
                    json!({}),
                )
            })?;
        self.publish(session_id, &event);
        Ok(())
    }

    fn select_permission(&self, session_id: &str, preset: &str) -> Result<(), SessionFailure> {
        let Some(preset) = dsh_permissions::PermissionPreset::parse(preset) else {
            return Err(SessionFailure::new(
                "gateway/bad-request",
                format!(
                    "unknown permission preset {preset:?} (available: workspace-write, danger-full-access)"
                ),
                json!({ "preset": preset }),
            ));
        };
        for (event_type, data) in [
            ("permission/preset", json!({ "preset": preset.name })),
            ("sandbox/mode", json!({ "mode": preset.mode.as_str() })),
            (
                "approval/policy",
                json!({ "policy": preset.approval_policy().as_str() }),
            ),
        ] {
            self.append_event(session_id, event_type, data)?;
        }
        Ok(())
    }

    fn cancel(&self, session_id: &str) -> Result<(), SessionFailure> {
        self.existing(session_id)?;
        if let Some(runner) = &self.runner {
            runner.cancel(session_id);
        }
        Ok(())
    }

    fn create(&self, request: &CreateSessionRequest) -> Result<CreatedSession, SessionFailure> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(requested) = &request.session_id {
            if let Some(handle) = sessions.get(requested)
                && handle.snapshot().events.is_empty()
            {
                return Ok(CreatedSession {
                    session_id: requested.clone(),
                    agent_preset: request.agent_preset.clone(),
                });
            }
            if !sessions.contains_key(requested)
                && self
                    .directory
                    .as_ref()
                    .is_some_and(|directory| directory.artifact(requested).is_ok())
            {
                return Ok(CreatedSession {
                    session_id: requested.clone(),
                    agent_preset: request.agent_preset.clone(),
                });
            }
        }
        let session_id = request
            .session_id
            .clone()
            .filter(|requested| !sessions.contains_key(requested))
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut header = SessionHeader::new(
            SessionId::new(session_id.clone()),
            dsh_session::now_millis(),
        );
        header.cwd = Some(request.cwd.clone());
        header.agent_preset = request.agent_preset.clone();
        let handle = self.persisted(&session_id, SessionStore::new(header), false);
        handle.persist_current();
        sessions.insert(session_id.clone(), handle);
        Ok(CreatedSession {
            session_id,
            agent_preset: request.agent_preset.clone(),
        })
    }

    fn rename(&self, session_id: &str, title: &str) -> Result<RenamedSession, SessionFailure> {
        let normalized = normalize_session_title(title, SESSION_TITLE_MAX_BYTES);
        if normalized.is_empty() {
            return Err(SessionFailure::new(
                "session/title-invalid",
                "session title must contain visible characters",
                json!({ "sessionId": session_id }),
            ));
        }
        let handle = self.existing(session_id)?;
        let event = handle
            .append(
                "session/title",
                json!({ "title": normalized, "messageSeqs": [], "source": { "kind": "user" } }),
                None,
                Vec::new(),
            )
            .map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot append the session title: {error}"),
                    json!({}),
                )
            })?;
        Ok(RenamedSession {
            title: normalized,
            seq: event.seq.get(),
        })
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<dsh_web::SessionSearchValue, SessionFailure> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut items = Vec::new();
        for (session_id, handle) in sessions.iter() {
            if dsh_web::session_search_memory(
                &handle.snapshot().events,
                session_id,
                query,
                limit,
                &mut items,
            ) {
                break;
            }
        }
        if let Some(directory) = &self.directory
            && directory.refresh().is_ok()
            && let Ok(persisted) = directory.search(query, limit)
        {
            for item in persisted.items {
                if !items
                    .iter()
                    .any(|live| live.session_id == item.session_id && live.snippet == item.snippet)
                {
                    items.push(item);
                }
            }
        }
        let has_more = items.len() > limit;
        items.truncate(limit);
        Ok(dsh_web::SessionSearchValue { items, has_more })
    }

    fn fork(
        &self,
        session_id: &str,
        at_seq: Option<u64>,
        origin: Option<&str>,
    ) -> Result<String, SessionFailure> {
        let source = self.existing(session_id)?.snapshot();
        let new_id = uuid::Uuid::new_v4().to_string();
        let child =
            dsh_web::fork_artifact(&source, &new_id, at_seq, origin, dsh_session::now_millis())?;
        let handle = self.persisted(&new_id, SessionStore::from_artifact(child), false);
        handle.persist_current();
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(new_id.clone(), handle);
        Ok(new_id)
    }

    fn append_event(
        &self,
        session_id: &str,
        event_type: &str,
        data: Value,
    ) -> Result<dsh_session::SessionEvent, SessionFailure> {
        let handle = self.existing(session_id)?;
        let event = handle
            .append(event_type, data, None, Vec::new())
            .map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot append the event: {error}"),
                    json!({}),
                )
            })?;
        self.publish(session_id, &event);
        Ok(event)
    }
}

/// Next sequence number a reader has not observed yet.
#[must_use]
pub fn cursor_of(handle: &SessionHandle) -> u64 {
    handle.next_seq().get()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use dsh_web::{CreateSessionRequest, SessionSource};

    struct RecordingRunner {
        spawns: AtomicUsize,
        continuations: AtomicUsize,
        cancels: AtomicUsize,
    }

    impl TurnRunner for RecordingRunner {
        fn attach(&self, _hub: Arc<EventHub>) {}

        fn spawn(&self, _handle: SessionHandle, _cursor: u64, _input: Vec<Value>, _source: Value) {
            self.spawns.fetch_add(1, Ordering::SeqCst);
        }

        fn spawn_continuation(&self, _handle: SessionHandle, _cursor: u64) {
            self.continuations.fetch_add(1, Ordering::SeqCst);
        }

        fn cancel(&self, _session_id: &str) {
            self.cancels.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn schedule_delivery_appends_a_message_and_wakes_the_continuation() {
        let runner = Arc::new(RecordingRunner {
            spawns: AtomicUsize::new(0),
            continuations: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
        });
        let sessions = LiveSessions::new(Some(runner.clone()), None).expect("sessions");
        SessionSource::create(
            &sessions,
            &CreateSessionRequest {
                session_id: Some("s-1".to_owned()),
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            },
        )
        .expect("create");
        let (message_id, session_id) = sessions
            .deliver_schedule("s-1", "check the queue".to_owned())
            .expect("deliver");
        assert_eq!(session_id, "s-1");
        assert!(message_id.starts_with("schedule-"));
        let artifact = SessionSource::artifact(&sessions, "s-1").expect("artifact");
        let event = artifact.events.last().expect("event");
        assert_eq!(event.event_type, "user/message");
        assert_eq!(event.data["id"], message_id);
        assert_eq!(event.data["source"]["kind"], "schedule");
        assert_eq!(event.data["content"][0]["text"], "check the queue");
        assert_eq!(runner.spawns.load(Ordering::SeqCst), 0);
        assert_eq!(runner.continuations.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn persists_and_reloads_a_session_log() {
        let directory = tempfile::tempdir().expect("session root");
        let sessions = LiveSessions::persistent(None, None, directory.path()).expect("sessions");
        SessionSource::create(
            &sessions,
            &CreateSessionRequest {
                session_id: Some("persisted".to_owned()),
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            },
        )
        .expect("create");
        SessionSource::prompt(
            &sessions,
            &PromptRequest {
                request_id: "request-1".to_owned(),
                session_id: "persisted".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({ "type": "text", "text": "remember this" })],
                client_time_zone: None,
            },
        )
        .expect("prompt");
        drop(sessions);

        let reopened = LiveSessions::persistent(None, None, directory.path()).expect("reopen");
        let listed = SessionSource::list(&reopened).expect("list");
        assert!(listed.iter().any(|row| row.session_id == "persisted"));
        let artifact = SessionSource::artifact(&reopened, "persisted").expect("artifact");
        assert!(
            artifact
                .events
                .iter()
                .any(|event| event.data.to_string().contains("remember this"))
        );
    }

    #[test]
    fn mirrors_a_session_into_the_official_jsonl_layout() {
        let directory = tempfile::tempdir().expect("session root");
        let sessions = LiveSessions::persistent(None, None, directory.path()).expect("sessions");
        SessionSource::create(
            &sessions,
            &CreateSessionRequest {
                session_id: Some("mirror-test".to_owned()),
                cwd: "/tmp/example".to_owned(),
                agent_preset: None,
            },
        )
        .expect("create");
        SessionSource::prompt(
            &sessions,
            &PromptRequest {
                request_id: "request-1".to_owned(),
                session_id: "mirror-test".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({ "type": "text", "text": "mirror this" })],
                client_time_zone: None,
            },
        )
        .expect("prompt");
        let path = directory
            .path()
            .join("rust")
            .join(project_key("/tmp/example"))
            .join(encode_session_segment("mirror-test"))
            .join("session.v4.jsonl");
        let text = std::fs::read_to_string(&path).expect("official session log");
        assert!(text.contains("mirror this"));
    }

    #[test]
    fn strips_surface_metadata_from_log_only_events() {
        let directory = tempfile::tempdir().expect("session root");
        let root = directory.path();
        let flat = root.join("bad.jsonl");
        let mirror_dir = root
            .join("rust")
            .join(project_key("/tmp/example"))
            .join(encode_session_segment("bad"));
        std::fs::create_dir_all(&mirror_dir).expect("mirror dir");
        let mirror = mirror_dir.join("session.v4.jsonl");
        let log = concat!(
            "{\"type\":\"session\",\"version\":4,\"id\":\"bad\",\"createdAt\":1,\"cwd\":\"/tmp/example\",\"isSeeded\":false,\"delegationDepth\":0}\n",
            "{\"type\":\"tool/call\",\"seq\":0,\"time\":1,\"data\":{\"turn\":1,\"step\":1,\"callId\":\"c1\",\"name\":\"read\",\"arguments\":\"{}\"},\"sourceEventSeqs\":[0]}\n",
            "{\"type\":\"step/end\",\"seq\":1,\"time\":2,\"data\":{\"turn\":1,\"step\":1},\"surfaceOp\":\"append\"}\n"
        );
        std::fs::write(&flat, log).expect("flat");
        std::fs::write(&mirror, log).expect("mirror");

        repair_ineligible_surface_metadata(root);

        for path in [&flat, &mirror] {
            let text = std::fs::read_to_string(path).expect("read");
            assert!(
                !text.contains("sourceEventSeqs"),
                "{} still carries sourceEventSeqs",
                path.display()
            );
            assert!(
                !text.contains("surfaceOp"),
                "{} still carries surfaceOp",
                path.display()
            );
            assert!(text.contains("\"tool/call\""));
        }
    }

    #[test]
    fn drops_advertised_tool_calls_that_never_started() {
        let directory = tempfile::tempdir().expect("session root");
        let root = directory.path();
        let events = vec![
            json!({"type":"session","version":4,"id":"bad","createdAt":1,"cwd":"/tmp/example","isSeeded":false,"delegationDepth":0}),
            json!({"type":"turn/start","seq":0,"time":1,"data":{"turn":1}}),
            json!({"type":"step/start","seq":1,"time":2,"data":{"turn":1,"step":1}}),
            json!({"type":"assistant/message","seq":2,"time":3,"data":{"turn":1,"step":1,"message":{"role":"assistant","id":"a1","source":{"kind":"model","provider":"p","model":"m"},"content":[{"type":"reasoning","text":"think"},{"type":"tool-call","id":"call_1","name":"echo","arguments":"{}"},{"type":"tool-call","id":"call_2","name":"echo","arguments":"{}"}]}},"surfaceOp":"append"}),
            json!({"type":"tool/call","seq":3,"time":4,"data":{"turn":1,"step":1,"callId":"call_1","name":"echo","arguments":"{}"}}),
            json!({"type":"tool/result","seq":4,"time":5,"data":{"turn":1,"step":1,"message":{"role":"tool","toolCallId":"call_1","id":"r1","source":{"kind":"tool","callId":"call_1"},"content":[],"isError":false}},"surfaceOp":"append","sourceEventSeqs":[3]}),
            json!({"type":"step/end","seq":5,"time":6,"data":{"turn":1,"step":1}}),
            json!({"type":"turn/end","seq":6,"time":7,"data":{"turn":1,"reason":{"kind":"aborted"}}}),
            json!({"type":"turn/start","seq":7,"time":8,"data":{"turn":2}}),
            json!({"type":"step/start","seq":8,"time":9,"data":{"turn":2,"step":1}}),
            json!({"type":"assistant/message","seq":9,"time":10,"data":{"turn":2,"step":1,"message":{"role":"assistant","id":"a2","source":{"kind":"model","provider":"p","model":"m"},"content":[{"type":"tool-call","id":"call_3","name":"echo","arguments":"{}"}]}},"surfaceOp":"append"}),
            json!({"type":"step/end","seq":10,"time":11,"data":{"turn":2,"step":1}}),
            json!({"type":"turn/end","seq":11,"time":12,"data":{"turn":2,"reason":{"kind":"aborted"}}}),
        ];
        let log = events
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let flat = root.join("bad.jsonl");
        std::fs::write(&flat, log).expect("flat");

        repair_unstarted_tool_calls(root);

        let events: Vec<Value> = std::fs::read_to_string(&flat)
            .expect("read")
            .lines()
            .map(|line| serde_json::from_str(line).expect("event"))
            .collect();
        let first = events[3]["data"]["message"]["content"]
            .as_array()
            .expect("first content");
        assert_eq!(first.len(), 2);
        assert!(first.iter().any(|block| block["id"] == json!("call_1")));
        assert!(!first.iter().any(|block| block["id"] == json!("call_2")));
        let second = events[10]["data"]["message"]["content"]
            .as_array()
            .expect("second content");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["type"], json!("text"));
    }

    #[test]
    fn backfills_the_rust_mirror_for_a_pre_split_session() {
        let directory = tempfile::tempdir().expect("session root");
        let root = directory.path();
        let sessions = LiveSessions::persistent(None, None, root).expect("sessions");
        SessionSource::create(
            &sessions,
            &CreateSessionRequest {
                session_id: Some("legacy".to_owned()),
                cwd: "/tmp/example".to_owned(),
                agent_preset: None,
            },
        )
        .expect("create");
        SessionSource::prompt(
            &sessions,
            &PromptRequest {
                request_id: "request-1".to_owned(),
                session_id: "legacy".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({ "type": "text", "text": "legacy prompt" })],
                client_time_zone: None,
            },
        )
        .expect("prompt");
        drop(sessions);

        let official = root
            .join("rust")
            .join(project_key("/tmp/example"))
            .join(encode_session_segment("legacy"))
            .join("session.v4.jsonl");
        let legacy = root
            .join(project_key("/tmp/example"))
            .join(encode_session_segment("legacy"))
            .join("session.v4.jsonl");
        let mirror = std::fs::read(&official).expect("rust mirror");
        std::fs::create_dir_all(legacy.parent().expect("parent")).expect("legacy dir");
        std::fs::write(&legacy, mirror).expect("legacy mirror");
        std::fs::remove_dir_all(root.join("rust")).expect("remove rust root");
        assert!(!official.is_file());

        let _reopened = LiveSessions::persistent(None, None, root).expect("reopen");
        let text = std::fs::read_to_string(&official).expect("backfilled mirror");
        assert!(text.contains("legacy prompt"));

        std::fs::write(&official, "truncated\n").expect("truncate mirror");
        let _reopened = LiveSessions::persistent(None, None, root).expect("reopen again");
        let text = std::fs::read_to_string(&official).expect("repaired mirror");
        assert!(text.contains("legacy prompt"));

        std::fs::remove_file(&legacy).expect("remove compatibility mirror");
        let _reopened = LiveSessions::persistent(None, None, root).expect("reopen once more");
        assert!(legacy.is_file(), "compatibility mirror is backfilled");
    }

    #[test]
    fn removes_legacy_empty_official_mirrors() {
        let directory = tempfile::tempdir().expect("session root");
        let root = directory.path();
        let project = root.join(project_key("/tmp/example"));
        let header = |id: &str| {
            json!({
                "type": "session",
                "version": 4,
                "id": id,
                "createdAt": 1,
                "cwd": "/tmp/example",
                "isSeeded": false,
                "delegationDepth": 0,
            })
            .to_string()
        };
        let write = |id: &str, official_lines: &str, flat_lines: &str| {
            let session = project.join(encode_session_segment(id));
            std::fs::create_dir_all(&session).expect("official dir");
            std::fs::write(session.join("session.v4.jsonl"), official_lines).expect("official");
            std::fs::write(root.join(format!("{id}.jsonl")), flat_lines).expect("flat");
        };
        write(
            "old-empty",
            &(header("old-empty") + "\n"),
            &(header("old-empty") + "\n"),
        );
        let sidecar = project.join(encode_session_segment("sidecar-empty"));
        std::fs::create_dir_all(&sidecar).expect("sidecar dir");
        std::fs::write(
            sidecar.join("session.v4.jsonl"),
            header("sidecar-empty") + "\n",
        )
        .expect("sidecar");
        write(
            "content",
            &(header("content") + "\n" + "{\"type\":\"user/message\"}\n"),
            &(header("content") + "\n"),
        );

        LiveSessions::persistent(None, None, root).expect("sessions");

        assert!(
            !project
                .join(encode_session_segment("old-empty"))
                .join("session.v4.jsonl")
                .exists()
        );
        assert!(root.join("old-empty.jsonl").is_file());
        assert!(sidecar.join("session.v4.jsonl").is_file());
        assert!(
            project
                .join(encode_session_segment("content"))
                .join("session.v4.jsonl")
                .is_file()
        );
    }

    #[test]
    fn a_session_without_events_does_not_appear_in_the_official_layout() {
        let directory = tempfile::tempdir().expect("session root");
        let sessions = LiveSessions::persistent(None, None, directory.path()).expect("sessions");
        SessionSource::create(
            &sessions,
            &CreateSessionRequest {
                session_id: Some("empty-mirror".to_owned()),
                cwd: "/tmp/example".to_owned(),
                agent_preset: None,
            },
        )
        .expect("create");
        let path = directory
            .path()
            .join("rust")
            .join(project_key("/tmp/example"))
            .join(encode_session_segment("empty-mirror"))
            .join("session.v4.jsonl");
        assert!(!path.exists(), "an empty session must not be mirrored");
        assert!(directory.path().join("empty-mirror.jsonl").is_file());

        SessionSource::prompt(
            &sessions,
            &PromptRequest {
                request_id: "request-1".to_owned(),
                session_id: "empty-mirror".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({ "type": "text", "text": "first event" })],
                client_time_zone: None,
            },
        )
        .expect("prompt");
        let text = std::fs::read_to_string(&path).expect("official session log");
        let mut lines = text.lines();
        assert!(
            lines
                .next()
                .expect("header")
                .contains("\"type\":\"session\"")
        );
        assert!(lines.any(|line| line.contains("first event")));
    }

    #[test]
    fn cancel_forwards_to_the_runner_and_rejects_unknown_sessions() {
        let runner = Arc::new(RecordingRunner {
            spawns: AtomicUsize::new(0),
            continuations: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
        });
        let sessions = LiveSessions::new(Some(runner.clone()), None).expect("sessions");
        SessionSource::create(
            &sessions,
            &CreateSessionRequest {
                session_id: Some("s-1".to_owned()),
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            },
        )
        .expect("create");
        SessionSource::cancel(&sessions, "s-1").expect("cancel");
        assert_eq!(runner.cancels.load(Ordering::SeqCst), 1);
        assert!(SessionSource::cancel(&sessions, "missing").is_err());
    }
}
