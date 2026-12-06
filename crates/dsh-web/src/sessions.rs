//! Session data served over the Web RPC/WebSocket protocol.
//!
//! The oracle serves `session/list`, `session/page`, `session/follow`, and
//! `session/state` from the live session service. The port has no agent session
//! service yet, so this module owns the seam: [`SessionSource`] is what the
//! protocol dispatcher reads, [`SessionDirectory`] is the durable implementation
//! over a session-log directory plus the SQLite index, and [`MemorySessions`] is
//! the in-process implementation the protocol tests drive.

use dsh_session::{SessionArtifact, SessionEvent, SessionHeader, SessionStore, SurfaceOp};
use dsh_session_query::{SessionIndex, SessionPointer};
use dsh_types::SessionId;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Upper bound on rows one `session/list` call returns.
pub const SESSION_LIST_LIMIT: u32 = 200;

/// Durable facts of one `session/list` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    /// Session identity.
    pub session_id: String,
    /// Ordering time of the newest durable activity.
    pub updated_at: u64,
    /// Whether the Session has no durable user message yet.
    pub blank: bool,
    /// Whether a live Agent currently owns the Session (live-registry fact).
    pub running: bool,
    /// Whether this host can open the Session's live Agent.
    pub agent_available: bool,
    /// Direct creator or side-conversation source.
    pub parent_session_id: Option<String>,
    /// Durable product classification.
    pub origin: Option<String>,
    /// Working directory the Session owns.
    pub cwd: Option<String>,
    /// Persistence-format status when this host reports one.
    pub format_status: Option<&'static str>,
}

impl SessionSummary {
    /// Project one row onto the `SessionSummary` wire value.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        let mut row = Map::new();
        row.insert(
            "agentAvailable".to_owned(),
            Value::Bool(self.agent_available),
        );
        if let Some(status) = self.format_status {
            row.insert("formatStatus".to_owned(), Value::String(status.to_owned()));
        }
        row.insert(
            "sessionId".to_owned(),
            Value::String(self.session_id.clone()),
        );
        row.insert("updatedAt".to_owned(), json!(self.updated_at));
        row.insert("running".to_owned(), Value::Bool(self.running));
        row.insert("blank".to_owned(), Value::Bool(self.blank));
        if let Some(parent) = &self.parent_session_id {
            row.insert("parentSessionId".to_owned(), Value::String(parent.clone()));
        }
        if let Some(origin) = &self.origin {
            row.insert("origin".to_owned(), Value::String(origin.clone()));
        }
        if let Some(cwd) = &self.cwd {
            row.insert("cwd".to_owned(), Value::String(cwd.clone()));
        }
        Value::Object(row)
    }
}

/// One accepted `session/prompt` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptRequest {
    /// Client-minted identity persisted on the accepted inbox input.
    pub request_id: String,
    /// Addressed Session.
    pub session_id: String,
    /// `queue` or `steer`.
    pub mode: String,
    /// Prompt content parts as the client sent them.
    pub content: Vec<Value>,
    /// Optional browser time zone.
    pub client_time_zone: Option<String>,
}

/// The configured maximum title size in UTF-8 bytes (`maxTitleBytes: 80`).
pub const SESSION_TITLE_MAX_BYTES: usize = 80;

fn is_control(character: char) -> bool {
    matches!(character, '\u{00}'..='\u{08}' | '\u{0B}'..='\u{0C}' | '\u{0E}'..='\u{1F}' | '\u{7F}'..='\u{9F}')
}

fn is_directional(character: char) -> bool {
    matches!(
        character,
        '\u{200B}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

fn clean_title(input: &str) -> String {
    let mut cleaned = String::new();
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\u{1B}' => match chars.peek().copied() {
                Some(']') => {
                    // OSC: skip through BEL or ST.
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{07}' {
                            break;
                        }
                        if next == '\u{1B}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some('[') => {
                    // CSI: skip parameters/intermediates and the final byte.
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            },
            '\u{9D}' => {
                for next in chars.by_ref() {
                    if next == '\u{07}' || next == '\u{9C}' {
                        break;
                    }
                }
            }
            '\u{9B}' => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            other if is_control(other) || is_directional(other) => {}
            other => cleaned.push(other),
        }
    }
    let mut collapsed = String::with_capacity(cleaned.len());
    for character in cleaned.chars() {
        if character.is_whitespace() {
            if !collapsed.is_empty() && !collapsed.ends_with(' ') {
                collapsed.push(' ');
            }
        } else {
            collapsed.push(character);
        }
    }
    collapsed.trim().to_owned()
}

fn truncate_title_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut used = 0;
    let mut output = String::new();
    for character in input.chars() {
        let bytes = character.len_utf8();
        if used + bytes > max_bytes {
            break;
        }
        output.push(character);
        used += bytes;
    }
    output.trim_end().to_owned()
}

/// Normalize one accepted Session title (`normalizeSessionTitle`).
#[must_use]
pub fn normalize_session_title(input: &str, max_bytes: usize) -> String {
    let cleaned = clean_title(input);
    truncate_title_bytes(&cleaned, max_bytes)
}

/// One `session/create` request after the dispatcher resolved the location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSessionRequest {
    /// Requested blank Session to reuse, or the identity of a new Session.
    pub session_id: Option<String>,
    /// Directory the Session owns.
    pub cwd: String,
    /// Agent preset the caller requested.
    pub agent_preset: Option<String>,
}

/// One accepted `session/create` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedSession {
    /// The created or reused Session identity.
    pub session_id: String,
    /// Preset the Session runs, when one was recorded.
    pub agent_preset: Option<String>,
}

/// One accepted `session/rename` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamedSession {
    /// Normalized accepted title.
    pub title: String,
    /// Durable event sequence of the title event.
    pub seq: u64,
}

/// One Session search hit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchItem {
    /// Session that owns the matched message.
    pub session_id: String,
    /// Bounded snippet, with `[` `]` around matched terms when the index provides them.
    pub snippet: String,
}

/// One Session search result page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchValue {
    /// Matched messages, best first.
    pub items: Vec<SessionSearchItem>,
    /// Whether more matches exist beyond this page.
    pub has_more: bool,
}

/// The configured maximum Session search query length.
pub const SESSION_SEARCH_QUERY_MAX_UTF16: usize = 500;
/// The maximum number of Session search results.
pub const SESSION_SEARCH_RESULT_LIMIT: usize = 20;

/// Why a [`SessionSource`] call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionFailure {
    /// Stable failure code.
    pub code: String,
    /// Human diagnostic.
    pub message: String,
    /// Structured detail object.
    pub details: Value,
}

impl SessionFailure {
    /// Build a failure with a JSON-object detail value.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }
}

/// Session data the Web protocol reads.
pub trait SessionSource: Send + Sync {
    /// List Sessions newest first.
    fn list(&self) -> Result<Vec<SessionSummary>, SessionFailure>;

    /// Read one complete Session log.
    fn artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure>;

    /// Flush live events into the stored log before a reader opens it.
    ///
    /// A source backed only by durable logs has nothing to flush, so the
    /// default does nothing. A source that serves a live Agent Session
    /// overrides this to commit its newest events first.
    ///
    /// # Errors
    ///
    /// The source's persistence failure.
    fn flush(&self, _session_id: &str) -> Result<(), SessionFailure> {
        Ok(())
    }

    /// Persist one accepted prompt and return the appended event.
    ///
    /// # Errors
    ///
    /// Returns [`SessionFailure`] when the Session is unknown, the request is
    /// not acceptable, or the log cannot be written.
    fn prompt(&self, request: &PromptRequest) -> Result<Option<SessionEvent>, SessionFailure>;

    /// Cancel the running Agent turn for one Session.
    ///
    /// # Errors
    ///
    /// The source cannot cancel turns or the Session is unknown.
    fn cancel(&self, _session_id: &str) -> Result<(), SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot cancel turns: no live turn runner is composed",
            json!({}),
        ))
    }

    /// Append the permission preset and its two canonical knob events.
    ///
    /// # Errors
    ///
    /// The source cannot write Session knobs or the Session is unknown.
    fn select_permission(&self, _session_id: &str, _preset: &str) -> Result<(), SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot switch permissions: no appendable Session source is composed",
            json!({}),
        ))
    }

    /// Append one durable `model/selection` event to a live Session.
    ///
    /// # Errors
    ///
    /// The source cannot append model selections or the Session is unknown.
    fn select_model(&self, _session_id: &str, _selection: &Value) -> Result<(), SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot select a model: no appendable Session source is composed",
            json!({}),
        ))
    }

    /// Create or reuse one Session.
    ///
    /// # Errors
    ///
    /// The source does not compose a Session service, or the log cannot be written.
    fn create(&self, _request: &CreateSessionRequest) -> Result<CreatedSession, SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot create a Session: no agent session service is composed",
            json!({}),
        ))
    }

    /// Normalize and append one user-owned title.
    ///
    /// # Errors
    ///
    /// Unknown Session, empty title, or a log write failure.
    fn rename(&self, _session_id: &str, _title: &str) -> Result<RenamedSession, SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot rename a Session: no session service is composed",
            json!({}),
        ))
    }

    /// Search visible message content.
    ///
    /// # Errors
    ///
    /// The source cannot search or the query cannot be indexed.
    fn search(&self, _query: &str, _limit: usize) -> Result<SessionSearchValue, SessionFailure> {
        Err(SessionFailure::new(
            "gateway/internal",
            "session search is unavailable: no session index is composed",
            json!({}),
        ))
    }

    /// Fork one Session prefix into a new Session.
    ///
    /// # Errors
    ///
    /// The source is unknown, the cut exceeds the log, or the child cannot be
    /// written.
    fn fork(
        &self,
        _session_id: &str,
        _at_seq: Option<u64>,
        _origin: Option<&str>,
    ) -> Result<String, SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot fork a Session: no session service is composed",
            json!({}),
        ))
    }

    /// Append one log-only event to a Session.
    ///
    /// # Errors
    ///
    /// The Session is unknown or the log cannot be written.
    fn append_event(
        &self,
        _session_id: &str,
        _event_type: &str,
        _data: Value,
    ) -> Result<SessionEvent, SessionFailure> {
        Err(SessionFailure::new(
            "gateway/invocation-unavailable",
            "this host cannot append Session events: no session service is composed",
            json!({}),
        ))
    }
}

/// `SessionWireHeader` projection of one log header.
#[must_use]
pub fn wire_header(artifact: &SessionArtifact) -> Value {
    let header = &artifact.header;
    let mut value = Map::new();
    value.insert("version".to_owned(), json!(header.version));
    value.insert("id".to_owned(), Value::String(header.id.to_string()));
    value.insert("createdAt".to_owned(), json!(header.created_at));
    if let Some(cwd) = &header.cwd {
        value.insert("cwd".to_owned(), Value::String(cwd.clone()));
    }
    if let Some(parent) = &header.parent_session {
        value.insert(
            "parentSession".to_owned(),
            Value::String(parent.to_string()),
        );
    }
    value.insert("isSeeded".to_owned(), Value::Bool(header.is_seeded));
    if let Some(origin) = &header.origin {
        value.insert("origin".to_owned(), Value::String(origin.clone()));
    }
    if header.delegation_depth != 0 {
        value.insert("delegationDepth".to_owned(), json!(header.delegation_depth));
    }
    if let Some(preset) = &header.agent_preset {
        value.insert("agentPreset".to_owned(), Value::String(preset.clone()));
    }
    Value::Object(value)
}

/// `SessionWireEvent` projection of one logical event.
#[must_use]
pub fn wire_event(event: &SessionEvent) -> Value {
    let mut value = Map::new();
    value.insert("type".to_owned(), Value::String(event.event_type.clone()));
    value.insert("seq".to_owned(), json!(event.seq.get()));
    value.insert("time".to_owned(), json!(event.time));
    value.insert("data".to_owned(), event.data.clone());
    if event.ignorable {
        value.insert("ignorable".to_owned(), Value::Bool(true));
    }
    if !event.source_event_seqs.is_empty() {
        value.insert(
            "sourceEventSeqs".to_owned(),
            Value::Array(
                event
                    .source_event_seqs
                    .iter()
                    .map(|seq| json!(seq))
                    .collect(),
            ),
        );
    }
    match event.surface_op {
        Some(SurfaceOp::Append) => {
            value.insert("surfaceOp".to_owned(), Value::String("append".to_owned()));
        }
        Some(SurfaceOp::Replace { start, end }) => {
            value.insert(
                "surfaceOp".to_owned(),
                json!({
                    "op": "replace",
                    "startSeq": start.get(),
                    "endSeq": end.get(),
                }),
            );
        }
        None => {}
    }
    Value::Object(value)
}

/// `SessionEventEntry` projection of one event.
#[must_use]
pub fn wire_record(event: &SessionEvent) -> Value {
    json!({ "type": "event", "event": wire_event(event) })
}

/// `SessionProjectionBaseline` projection at one cursor.
///
/// The port composes no projection providers yet, so every cut reports its
/// watermark with no values; the Client treats an absent key as an absent
/// capability at this cut.
#[must_use]
pub fn projection_baseline(cursor: u64) -> Value {
    json!({ "asOfSeq": cursor, "values": {} })
}

/// Next log cursor of one artifact (one past its last event).
#[must_use]
pub fn artifact_cursor(artifact: &SessionArtifact) -> u64 {
    artifact
        .events
        .last()
        .map_or(0, |event| event.seq.get().saturating_add(1))
}

/// Inclusive log cursor of one artifact: its last event seq, or `-1` when empty.
///
/// The Client journal treats a cursor as the inclusive last durable sequence, so
/// an opening page's tail must equal this value and `throughSeq` selects events
/// up to and including it.
#[must_use]
pub fn artifact_seq(artifact: &SessionArtifact) -> i64 {
    artifact.events.last().map_or(-1, |event| {
        i64::try_from(event.seq.get()).unwrap_or(i64::MAX)
    })
}

/// Whether one artifact still holds no durable user message.
#[must_use]
pub fn artifact_is_blank(artifact: &SessionArtifact) -> bool {
    !artifact
        .events
        .iter()
        .any(|event| event.event_type == "user/message")
}

/// Newest durable activity time of one artifact.
#[must_use]
pub fn artifact_updated_at(artifact: &SessionArtifact) -> u64 {
    artifact
        .events
        .last()
        .map_or(artifact.header.created_at, |event| event.time)
}

/// Build a summary from one parsed artifact.
#[must_use]
pub fn summary_of(artifact: &SessionArtifact) -> SessionSummary {
    SessionSummary {
        session_id: artifact.header.id.to_string(),
        updated_at: artifact_updated_at(artifact),
        blank: artifact_is_blank(artifact),
        running: false,
        agent_available: false,
        parent_session_id: artifact
            .header
            .parent_session
            .as_ref()
            .map(ToString::to_string),
        origin: artifact.header.origin.clone(),
        cwd: artifact.header.cwd.clone(),
        format_status: Some("current"),
    }
}

fn title_append_failure(error: dsh_session::SessionFormatError) -> SessionFailure {
    SessionFailure::new(
        "gateway/internal",
        format!("cannot append the session title: {error}"),
        json!({}),
    )
}

/// Build the child artifact for a fork.
///
/// # Errors
///
/// The requested cut is beyond the source log.
pub fn fork_artifact(
    source: &SessionArtifact,
    new_id: &str,
    at_seq: Option<u64>,
    origin: Option<&str>,
    created_at: u64,
) -> Result<SessionArtifact, SessionFailure> {
    let limit = at_seq.map_or(source.events.len(), |seq| {
        usize::try_from(seq).unwrap_or(usize::MAX).saturating_add(1)
    });
    if limit > source.events.len() {
        return Err(SessionFailure::new(
            "gateway/bad-request",
            format!(
                "fork sequence {at_seq:?} exceeds the log end {}",
                source.events.len()
            ),
            json!({ "atSeq": at_seq }),
        ));
    }
    let mut header = source.header.clone();
    header.id = SessionId::new(new_id.to_owned());
    header.created_at = created_at;
    header.parent_session = Some(source.header.id.clone());
    header.is_seeded = true;
    header.seed_length = Some(limit as u64);
    if let Some(origin) = origin {
        header.origin = Some(origin.to_owned());
    }
    Ok(SessionArtifact {
        header,
        inherited_event_count: Some(limit as u64),
        events: source.events[..limit].to_vec(),
    })
}

/// Build one bounded search snippet from a message event body.
#[must_use]
pub fn session_snippet(data: &Value, _query: &str) -> String {
    let text = if let Some(content) = data.get("content").and_then(Value::as_array) {
        content
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        data.to_string()
    };
    let trimmed = text.trim();
    let mut snippet: String = trimmed.chars().take(240).collect();
    if trimmed.chars().count() > 240 {
        snippet.push('…');
    }
    snippet
}

/// Accumulate matching message hits from one in-memory event list.
#[must_use]
pub fn session_search_memory(
    events: &[SessionEvent],
    session_id: &str,
    query: &str,
    limit: usize,
    items: &mut Vec<SessionSearchItem>,
) -> bool {
    let needle = query.to_lowercase();
    for event in events {
        if event.event_type != "user/message" && event.event_type != "assistant/message" {
            continue;
        }
        if !event.data.to_string().to_lowercase().contains(&needle) {
            continue;
        }
        items.push(SessionSearchItem {
            session_id: session_id.to_owned(),
            snippet: session_snippet(&event.data, query),
        });
        if items.len() > limit {
            return true;
        }
    }
    false
}

/// Append one `user/message` surface event for an accepted prompt.
pub fn append_prompt(
    store: &mut SessionStore,
    request: &PromptRequest,
) -> Result<SessionEvent, SessionFailure> {
    let mut blocks = Vec::new();
    for part in &request.content {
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
                let media_type = object
                    .get("mediaType")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream");
                let data = object
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let mut block = Map::new();
                block.insert("type".to_owned(), Value::String("image".to_owned()));
                block.insert("mediaType".to_owned(), Value::String(media_type.to_owned()));
                block.insert("data".to_owned(), Value::String(data.to_owned()));
                if let Some(name) = object.get("name").and_then(Value::as_str) {
                    block.insert("name".to_owned(), Value::String(name.to_owned()));
                }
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
    let mut data = Map::new();
    data.insert("role".to_owned(), Value::String("user".to_owned()));
    data.insert("id".to_owned(), Value::String(request.request_id.clone()));
    data.insert("content".to_owned(), Value::Array(blocks));
    data.insert(
        "source".to_owned(),
        json!({ "kind": "user", "rpcId": request.request_id }),
    );
    if let Some(zone) = &request.client_time_zone {
        data.insert("clientTimeZone".to_owned(), Value::String(zone.clone()));
    }
    store
        .append(
            "user/message",
            Value::Object(data),
            Some(SurfaceOp::Append),
            Vec::new(),
        )
        .map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot append the prompt: {error}"),
                json!({}),
            )
        })
}

/// One durable session-log directory plus its SQLite index.
///
/// The directory holds `<session-id>.jsonl` logs; `sessions.sqlite` beside them
/// is the rebuildable index. [`SessionDirectory::refresh`] reindexes every log
/// it finds, so `session/list` reads the index while history reads the log.
pub struct SessionDirectory {
    root: PathBuf,
    catalog: Mutex<Catalog>,
}

struct Catalog {
    index: SessionIndex,
    summaries: HashMap<String, SessionSummary>,
}

impl std::fmt::Debug for SessionDirectory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionDirectory")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl SessionDirectory {
    /// Open the directory and index every log it currently holds.
    ///
    /// # Errors
    ///
    /// Returns [`SessionFailure`] when the directory or its index cannot be
    /// opened.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, SessionFailure> {
        let root = root.into();
        let index_path = root.join("sessions.sqlite");
        let index = SessionIndex::open(&index_path).map_err(index_failure)?;
        let directory = Self {
            root,
            catalog: Mutex::new(Catalog {
                index,
                summaries: HashMap::new(),
            }),
        };
        directory.refresh()?;
        Ok(directory)
    }

    /// Session-log directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of one Session log.
    #[must_use]
    pub fn log_path(&self, session_id: &str) -> PathBuf {
        self.root.join(format!("{session_id}.jsonl"))
    }

    fn catalog(&self) -> MutexGuard<'_, Catalog> {
        self.catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reindex every `*.jsonl` log in the directory.
    ///
    /// # Errors
    ///
    /// Returns [`SessionFailure`] when the directory cannot be listed or a log
    /// cannot be parsed or indexed.
    pub fn refresh(&self) -> Result<(), SessionFailure> {
        let entries = std::fs::read_dir(&self.root).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!(
                    "cannot read session directory {}: {error}",
                    self.root.display()
                ),
                json!({}),
            )
        })?;
        let mut artifacts = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot read a session directory entry: {error}"),
                    json!({}),
                )
            })?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let text = std::fs::read_to_string(&path).map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot read session log {}: {error}", path.display()),
                    json!({}),
                )
            })?;
            let artifact = SessionArtifact::read_jsonl(&text).map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot parse session log {}: {error}", path.display()),
                    json!({}),
                )
            })?;
            artifacts.push(artifact);
        }
        let mut catalog = self.catalog();
        catalog.summaries.clear();
        for artifact in &artifacts {
            let summary = summary_of(artifact);
            let revision = format!("{}-{}", artifact.events.len(), summary.updated_at);
            catalog
                .index
                .upsert(&summary.session_id, artifact, &revision, 1)
                .map_err(index_failure)?;
            catalog
                .summaries
                .insert(summary.session_id.clone(), summary);
        }
        // Drop index rows whose log disappeared.
        let live: Vec<String> = artifacts
            .iter()
            .map(|artifact| artifact.header.id.to_string())
            .collect();
        let indexed: Vec<SessionPointer> = catalog
            .index
            .list(SESSION_LIST_LIMIT, 0)
            .map_err(index_failure)?;
        for pointer in indexed {
            if !live.contains(&pointer.id) {
                catalog.index.remove(&pointer.id).map_err(index_failure)?;
                catalog.summaries.remove(&pointer.id);
            }
        }
        Ok(())
    }

    fn read_artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure> {
        let path = self.log_path(session_id);
        let text = std::fs::read_to_string(&path).map_err(|error| {
            SessionFailure::new(
                "session/conflict",
                format!("session {session_id:?} has no readable log: {error}"),
                json!({ "sessionId": session_id }),
            )
        })?;
        SessionArtifact::read_jsonl(&text).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot parse session log {}: {error}", path.display()),
                json!({}),
            )
        })
    }
}

impl SessionSource for SessionDirectory {
    fn list(&self) -> Result<Vec<SessionSummary>, SessionFailure> {
        let catalog = self.catalog();
        let pointers = catalog
            .index
            .list(SESSION_LIST_LIMIT, 0)
            .map_err(index_failure)?;
        let mut summaries = Vec::with_capacity(pointers.len());
        for pointer in pointers {
            if let Some(summary) = catalog.summaries.get(&pointer.id) {
                summaries.push(summary.clone());
                continue;
            }
            summaries.push(SessionSummary {
                session_id: pointer.id.clone(),
                updated_at: pointer.created_at,
                blank: true,
                running: false,
                agent_available: false,
                parent_session_id: pointer.parent_session.clone(),
                origin: None,
                cwd: pointer.cwd.clone(),
                format_status: Some("current"),
            });
        }
        Ok(summaries)
    }

    fn artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure> {
        self.read_artifact(session_id)
    }

    fn flush(&self, _session_id: &str) -> Result<(), SessionFailure> {
        // An external writer may have appended to any log since the last scan.
        self.refresh()
    }

    fn prompt(&self, request: &PromptRequest) -> Result<Option<SessionEvent>, SessionFailure> {
        let artifact = self.read_artifact(&request.session_id)?;
        let mut store = SessionStore::from_artifact(artifact);
        let event = append_prompt(&mut store, request)?;
        let text = store.artifact().write_jsonl_v4().map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write session log: {error}"),
                json!({}),
            )
        })?;
        std::fs::write(self.log_path(&request.session_id), text).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write session log: {error}"),
                json!({}),
            )
        })?;
        self.refresh()?;
        Ok(Some(event))
    }

    fn create(&self, request: &CreateSessionRequest) -> Result<CreatedSession, SessionFailure> {
        let session_id = request
            .session_id
            .clone()
            .filter(|requested| !self.log_path(requested).exists())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut header = SessionHeader::new(
            SessionId::new(session_id.clone()),
            dsh_session::now_millis(),
        );
        header.cwd = Some(request.cwd.clone());
        let artifact = SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        };
        let text = artifact.write_jsonl_v4().map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot encode the new session log: {error}"),
                json!({}),
            )
        })?;
        std::fs::write(self.log_path(&session_id), text).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write the new session log: {error}"),
                json!({}),
            )
        })?;
        self.refresh()?;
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
        let artifact = self.read_artifact(session_id)?;
        let mut store = SessionStore::from_artifact(artifact);
        let event = store
            .append(
                "session/title",
                json!({ "title": normalized, "messageSeqs": [], "source": { "kind": "user" } }),
                None,
                Vec::new(),
            )
            .map_err(title_append_failure)?;
        let text = store.artifact().write_jsonl_v4().map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write session log: {error}"),
                json!({}),
            )
        })?;
        std::fs::write(self.log_path(session_id), text).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write session log: {error}"),
                json!({}),
            )
        })?;
        self.refresh()?;
        Ok(RenamedSession {
            title: normalized,
            seq: event.seq.get(),
        })
    }

    fn search(&self, query: &str, limit: usize) -> Result<SessionSearchValue, SessionFailure> {
        let catalog = self
            .catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let page = ((limit.max(1) + 1) * 4) as u32;
        let hits = catalog.index.search(query, page).map_err(|error| {
            SessionFailure::new(
                "gateway/bad-request",
                format!("session search failed: {error}"),
                json!({}),
            )
        })?;
        let mut items: Vec<SessionSearchItem> = hits
            .into_iter()
            .filter(|hit| {
                hit.surface == 1
                    && matches!(
                        hit.event_type.as_str(),
                        "user" | "assistant" | "user/message" | "assistant/message"
                    )
            })
            .map(|hit| SessionSearchItem {
                session_id: hit.session_id,
                snippet: hit.snippet,
            })
            .collect();
        let has_more = items.len() > limit;
        items.truncate(limit);
        Ok(SessionSearchValue { items, has_more })
    }

    fn fork(
        &self,
        session_id: &str,
        at_seq: Option<u64>,
        origin: Option<&str>,
    ) -> Result<String, SessionFailure> {
        let source = self.read_artifact(session_id)?;
        let new_id = uuid::Uuid::new_v4().to_string();
        let child = fork_artifact(&source, &new_id, at_seq, origin, dsh_session::now_millis())?;
        let text = child.write_jsonl_v4().map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot encode the forked session: {error}"),
                json!({}),
            )
        })?;
        std::fs::write(self.log_path(&new_id), text).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write the forked session: {error}"),
                json!({}),
            )
        })?;
        self.refresh()?;
        Ok(new_id)
    }

    fn append_event(
        &self,
        session_id: &str,
        event_type: &str,
        data: Value,
    ) -> Result<SessionEvent, SessionFailure> {
        let artifact = self.read_artifact(session_id)?;
        let mut store = SessionStore::from_artifact(artifact);
        let event = store
            .append(event_type, data, None, Vec::new())
            .map_err(title_append_failure)?;
        let text = store.artifact().write_jsonl_v4().map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot encode the session log: {error}"),
                json!({}),
            )
        })?;
        std::fs::write(self.log_path(session_id), text).map_err(|error| {
            SessionFailure::new(
                "gateway/internal",
                format!("cannot write the session log: {error}"),
                json!({}),
            )
        })?;
        self.refresh()?;
        Ok(event)
    }
}

fn index_failure(error: dsh_session_query::SessionQueryError) -> SessionFailure {
    SessionFailure::new(
        "gateway/internal",
        format!("session index: {error}"),
        json!({}),
    )
}

/// In-process sessions used by the protocol tests and by a headless host that
/// composes no durable directory.
#[derive(Default)]
pub struct MemorySessions {
    sessions: Mutex<HashMap<String, SessionStore>>,
}

impl std::fmt::Debug for MemorySessions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("MemorySessions").finish()
    }
}

impl MemorySessions {
    /// Create an empty in-memory catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert one artifact under its header identity.
    pub fn insert(&self, artifact: SessionArtifact) {
        let id = artifact.header.id.to_string();
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, SessionStore::from_artifact(artifact));
    }

    fn with_store<T>(
        &self,
        session_id: &str,
        read: impl FnOnce(&SessionStore) -> Result<T, SessionFailure>,
    ) -> Result<T, SessionFailure> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.get(session_id).ok_or_else(|| {
            SessionFailure::new(
                "session/conflict",
                format!("session {session_id:?} is not known to this host"),
                json!({ "sessionId": session_id }),
            )
        })?;
        read(store)
    }
}

impl SessionSource for MemorySessions {
    fn list(&self) -> Result<Vec<SessionSummary>, SessionFailure> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut summaries: Vec<SessionSummary> = sessions
            .values()
            .map(|store| summary_of(store.artifact()))
            .collect();
        summaries.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.session_id.cmp(&right.session_id))
        });
        Ok(summaries)
    }

    fn artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure> {
        self.with_store(session_id, |store| Ok(store.artifact().clone()))
    }

    fn prompt(&self, request: &PromptRequest) -> Result<Option<SessionEvent>, SessionFailure> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.get_mut(&request.session_id).ok_or_else(|| {
            SessionFailure::new(
                "session/conflict",
                format!("session {:?} is not known to this host", request.session_id),
                json!({ "sessionId": request.session_id }),
            )
        })?;
        Ok(Some(append_prompt(store, request)?))
    }

    fn select_model(&self, session_id: &str, selection: &Value) -> Result<(), SessionFailure> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.get_mut(session_id).ok_or_else(|| {
            SessionFailure::new(
                "session/conflict",
                format!("session {session_id:?} is not known to this host"),
                json!({ "sessionId": session_id }),
            )
        })?;
        store
            .append("model/selection", selection.clone(), None, Vec::new())
            .map(|_| ())
            .map_err(|error| {
                SessionFailure::new(
                    "gateway/internal",
                    format!("cannot append model/selection: {error}"),
                    json!({}),
                )
            })
    }

    fn select_permission(&self, session_id: &str, preset: &str) -> Result<(), SessionFailure> {
        let Some(preset) = dsh_permissions::PermissionPreset::parse(preset) else {
            return Err(SessionFailure::new(
                "gateway/bad-request",
                format!("unknown permission preset {preset:?}"),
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

    fn create(&self, request: &CreateSessionRequest) -> Result<CreatedSession, SessionFailure> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(requested) = &request.session_id
            && let Some(store) = sessions.get(requested)
            && store.artifact().events.is_empty()
        {
            return Ok(CreatedSession {
                session_id: requested.clone(),
                agent_preset: request.agent_preset.clone(),
            });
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
        sessions.insert(session_id.clone(), SessionStore::new(header));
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
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.get_mut(session_id).ok_or_else(|| {
            SessionFailure::new(
                "session/conflict",
                format!("session {session_id:?} is not known to this host"),
                json!({ "sessionId": session_id }),
            )
        })?;
        let event = store
            .append(
                "session/title",
                json!({ "title": normalized, "messageSeqs": [], "source": { "kind": "user" } }),
                None,
                Vec::new(),
            )
            .map_err(title_append_failure)?;
        Ok(RenamedSession {
            title: normalized,
            seq: event.seq.get(),
        })
    }

    fn search(&self, query: &str, limit: usize) -> Result<SessionSearchValue, SessionFailure> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut items = Vec::new();
        for (session_id, store) in sessions.iter() {
            if session_search_memory(
                &store.artifact().events,
                session_id,
                query,
                limit,
                &mut items,
            ) {
                break;
            }
        }
        let has_more = items.len() > limit;
        items.truncate(limit);
        Ok(SessionSearchValue { items, has_more })
    }

    fn fork(
        &self,
        session_id: &str,
        at_seq: Option<u64>,
        origin: Option<&str>,
    ) -> Result<String, SessionFailure> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let source = sessions
            .get(session_id)
            .ok_or_else(|| {
                SessionFailure::new(
                    "session/conflict",
                    format!("session {session_id:?} is not known to this host"),
                    json!({ "sessionId": session_id }),
                )
            })?
            .artifact()
            .clone();
        let new_id = uuid::Uuid::new_v4().to_string();
        let child = fork_artifact(&source, &new_id, at_seq, origin, dsh_session::now_millis())?;
        sessions.insert(new_id.clone(), SessionStore::from_artifact(child));
        Ok(new_id)
    }

    fn append_event(
        &self,
        session_id: &str,
        event_type: &str,
        data: Value,
    ) -> Result<SessionEvent, SessionFailure> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.get_mut(session_id).ok_or_else(|| {
            SessionFailure::new(
                "session/conflict",
                format!("session {session_id:?} is not known to this host"),
                json!({ "sessionId": session_id }),
            )
        })?;
        store
            .append(event_type, data, None, Vec::new())
            .map_err(title_append_failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionHeader;
    use dsh_types::SessionId;

    fn artifact(id: &str) -> SessionArtifact {
        SessionArtifact {
            header: SessionHeader::new(SessionId::new(id), 7),
            inherited_event_count: None,
            events: Vec::new(),
        }
    }

    #[test]
    fn projects_the_oracle_wire_header_and_event() {
        let mut artifact = artifact("s-1");
        artifact.header.cwd = Some("/work".to_owned());
        artifact.header.delegation_depth = 2;
        let event = SessionEvent {
            seq: dsh_types::SessionSeq::new(3),
            time: 11,
            event_type: "user/message".to_owned(),
            data: json!({"id": "m-1"}),
            ignorable: false,
            source_event_seqs: vec![1, 2],
            surface_op: Some(SurfaceOp::Replace {
                start: dsh_types::SessionSeq::new(1),
                end: dsh_types::SessionSeq::new(2),
            }),
        };
        artifact.events.push(event.clone());
        let header = wire_header(&artifact);
        assert_eq!(header["version"], 4);
        assert_eq!(header["id"], "s-1");
        assert_eq!(header["createdAt"], 7);
        assert_eq!(header["cwd"], "/work");
        assert_eq!(header["isSeeded"], false);
        assert_eq!(header["delegationDepth"], 2);
        assert_eq!(
            wire_event(&event),
            json!({
                "type": "user/message",
                "seq": 3,
                "time": 11,
                "data": { "id": "m-1" },
                "sourceEventSeqs": [1, 2],
                "surfaceOp": { "op": "replace", "startSeq": 1, "endSeq": 2 },
            })
        );
        assert_eq!(
            wire_record(&event),
            json!({"type": "event", "event": wire_event(&event)})
        );
        assert_eq!(projection_baseline(4), json!({"asOfSeq": 4, "values": {}}));
        assert_eq!(artifact_cursor(&artifact), 4);
        assert!(!artifact_is_blank(&artifact));
    }

    #[test]
    fn memory_source_lists_and_prompts() {
        let sessions = MemorySessions::new();
        let mut artifact = artifact("s-1");
        artifact.header.cwd = Some("/work".to_owned());
        sessions.insert(artifact);
        let rows = sessions.list().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id, "s-1");
        assert!(rows[0].blank);
        let event = sessions
            .prompt(&PromptRequest {
                request_id: "r-1".to_owned(),
                session_id: "s-1".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({"type": "text", "text": "hi"})],
                client_time_zone: None,
            })
            .expect("prompt")
            .expect("event");
        assert_eq!(event.event_type, "user/message");
        assert_eq!(event.surface_op, Some(SurfaceOp::Append));
        let rows = sessions.list().expect("list");
        assert!(!rows[0].blank);
        assert_eq!(
            sessions.artifact("missing").expect_err("missing").code,
            "session/conflict"
        );
    }

    #[test]
    fn directory_indexes_logs_and_reads_history() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut artifact = artifact("s-1");
        artifact.header.cwd = Some("/work".to_owned());
        let mut store = SessionStore::from_artifact(artifact);
        append_prompt(
            &mut store,
            &PromptRequest {
                request_id: "r-1".to_owned(),
                session_id: "s-1".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({"type": "text", "text": "hi"})],
                client_time_zone: None,
            },
        )
        .expect("append");
        std::fs::write(
            dir.path().join("s-1.jsonl"),
            store.artifact().write_jsonl_v4().expect("write"),
        )
        .expect("fs");
        let directory = SessionDirectory::open(dir.path()).expect("open");
        let rows = directory.list().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id, "s-1");
        assert!(!rows[0].blank);
        let artifact = directory.artifact("s-1").expect("artifact");
        assert_eq!(artifact.events.len(), 1);
        assert_eq!(
            directory
                .prompt(&PromptRequest {
                    request_id: "r-2".to_owned(),
                    session_id: "s-1".to_owned(),
                    mode: "queue".to_owned(),
                    content: vec![json!({"type": "text", "text": "again"})],
                    client_time_zone: None,
                })
                .expect("prompt")
                .expect("event")
                .seq
                .get(),
            1
        );
        assert_eq!(directory.artifact("s-1").expect("artifact").events.len(), 2);
    }

    #[test]
    fn directory_flush_indexes_a_log_written_after_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let directory = SessionDirectory::open(dir.path()).expect("open");
        assert!(directory.list().expect("list").is_empty());
        let mut store = SessionStore::from_artifact(artifact("s-2"));
        append_prompt(
            &mut store,
            &PromptRequest {
                request_id: "r-2".to_owned(),
                session_id: "s-2".to_owned(),
                mode: "queue".to_owned(),
                content: vec![json!({"type": "text", "text": "live"})],
                client_time_zone: None,
            },
        )
        .expect("append");
        std::fs::write(
            dir.path().join("s-2.jsonl"),
            store.artifact().write_jsonl_v4().expect("write"),
        )
        .expect("fs");
        directory.flush("s-2").expect("flush");
        let rows = directory.list().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id, "s-2");
    }
    fn text_prompt(session_id: &str, request_id: &str, text: &str) -> PromptRequest {
        PromptRequest {
            request_id: request_id.to_owned(),
            session_id: session_id.to_owned(),
            mode: "queue".to_owned(),
            content: vec![json!({ "type": "text", "text": text })],
            client_time_zone: None,
        }
    }

    #[tokio::test]
    async fn memory_search_finds_messages_and_bounds_the_page() {
        let sessions = MemorySessions::new();
        let created = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            })
            .expect("create");
        sessions
            .prompt(&text_prompt(&created.session_id, "r-1", "hello world"))
            .expect("prompt");
        sessions
            .prompt(&text_prompt(&created.session_id, "r-2", "unrelated"))
            .expect("prompt");
        let found = sessions.search("hello", 20).expect("search");
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].session_id, created.session_id);
        assert!(found.items[0].snippet.contains("hello"));
        assert!(!found.has_more);
        assert!(
            sessions
                .search("nothing-matches", 20)
                .expect("none")
                .items
                .is_empty()
        );
    }

    #[tokio::test]
    async fn directory_search_uses_the_fts_index() {
        let directory = tempfile::tempdir().expect("dir");
        let sessions = SessionDirectory::open(directory.path()).expect("open");
        let created = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            })
            .expect("create");
        sessions
            .prompt(&text_prompt(
                &created.session_id,
                "r-1",
                "find the needle here",
            ))
            .expect("prompt");
        let found = sessions.search("needle", 20).expect("search");
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].session_id, created.session_id);
        assert!(found.items[0].snippet.contains("needle"));
    }
}
