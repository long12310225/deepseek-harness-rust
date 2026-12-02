//! Model-facing session listing, workspace listing, and prior-session search.
//!
//! Ports `@deepseek-ai/dsh-tool-session-list` (`list_workspace`,
//! `list_session`) and the `session_search` tool of
//! `@deepseek-ai/dsh-tool-session-query`. Both list tools are header-only
//! reads over the disposable index plus optional title/archive metadata; a
//! missing Workspace registry or title source is a deployment seam, so this
//! crate accepts them as traits instead of owning another agent's service.

use std::sync::{Arc, Mutex, MutexGuard};

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};

use crate::{SearchHit, SessionIndex, SessionPointer};

/// Entries per page when the model passes no `limit`.
pub const DEFAULT_PAGE_LIMIT: u32 = 20;

/// Largest accepted `limit`.
pub const MAX_PAGE_LIMIT: u32 = 100;

/// Default maximum number of authorized search hits returned by one call.
pub const DEFAULT_MAX_SEARCH_RESULTS: u32 = 100;

/// The fixed prior-history guidance rendered as a system-prompt section while
/// these tools are visible.
pub const SESSION_QUERY_PROMPT: &str = "Use session_search to find relevant work from prior sessions, or session_event_search to search earlier \
     events in one session. Search results are cursor-free and workspace-scoped. Follow a useful hit with \
     session_trace, session_event_trace, or session_event_read when you need lineage, relationships, or exact data.";

/// One workspace record as the model sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceEntry {
    /// Workspace identity.
    pub workspace_id: String,
    /// Display title.
    pub title: String,
    /// Project path.
    pub path: String,
    /// Creation time in epoch milliseconds.
    pub created_at: i64,
    /// Update time in epoch milliseconds.
    pub updated_at: i64,
}

/// The Workspace registry facts the listing tools need.
pub trait WorkspaceCatalog: Send + Sync {
    /// Every workspace in registry order, including empty ones.
    fn workspaces(&self) -> Vec<WorkspaceEntry>;

    /// Member Session ids of one workspace, or `None` when it is unknown.
    fn session_ids(&self, workspace_id: &str) -> Option<Vec<String>>;
}

/// A deployment without a Workspace registry.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoWorkspaces;

impl WorkspaceCatalog for NoWorkspaces {
    fn workspaces(&self) -> Vec<WorkspaceEntry> {
        Vec::new()
    }

    fn session_ids(&self, _workspace_id: &str) -> Option<Vec<String>> {
        None
    }
}

/// Session title and activity metadata the listing tools read.
pub trait SessionMetadata: Send + Sync {
    /// The Session's available title, if any.
    fn title(&self, session_id: &str) -> Option<String>;

    /// Epoch milliseconds of the latest human prompt, when known.
    fn last_prompt_at(&self, session_id: &str) -> Option<i64>;

    /// Whether a Session is archived.
    fn is_archived(&self, _session_id: &str) -> bool {
        false
    }
}

/// A deployment without a projection cache: titles are unavailable and
/// activity falls back to creation time.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoMetadata;

impl SessionMetadata for NoMetadata {
    fn title(&self, _session_id: &str) -> Option<String> {
        None
    }

    fn last_prompt_at(&self, _session_id: &str) -> Option<i64> {
        None
    }
}

/// The shared tool state.
pub struct SessionQueryTools {
    index: Arc<Mutex<SessionIndex>>,
    workspaces: Arc<dyn WorkspaceCatalog>,
    metadata: Arc<dyn SessionMetadata>,
    max_search_results: u32,
}

impl std::fmt::Debug for SessionQueryTools {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionQueryTools")
            .field("max_search_results", &self.max_search_results)
            .finish_non_exhaustive()
    }
}

impl SessionQueryTools {
    /// Build the shared tool state with the shipped search cap.
    #[must_use]
    pub fn new(
        index: Arc<Mutex<SessionIndex>>,
        workspaces: Arc<dyn WorkspaceCatalog>,
        metadata: Arc<dyn SessionMetadata>,
    ) -> Self {
        Self {
            index,
            workspaces,
            metadata,
            max_search_results: DEFAULT_MAX_SEARCH_RESULTS,
        }
    }

    /// Replace the maximum number of authorized search hits.
    #[must_use]
    pub fn with_max_search_results(mut self, max_search_results: u32) -> Self {
        self.max_search_results = max_search_results.max(1);
        self
    }

    /// The configured search cap.
    #[must_use]
    pub fn max_search_results(&self) -> u32 {
        self.max_search_results
    }

    fn index(&self) -> Result<MutexGuard<'_, SessionIndex>, ToolError> {
        self.index.lock().map_err(|_| {
            ToolError::new(
                "SESSION_QUERY_UNAVAILABLE",
                "the session index is unavailable",
            )
        })
    }
}

fn text_content(value: &str) -> Vec<Value> {
    vec![json!({"type": "text", "text": value})]
}

fn json_text(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

fn iso(epoch_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms)
        .unwrap_or_else(|| chrono::DateTime::from_timestamp_millis(0).expect("epoch"))
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

fn resolve_page(arguments: &Value) -> Result<(u32, u32), ToolError> {
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => DEFAULT_PAGE_LIMIT,
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (1..=MAX_PAGE_LIMIT).contains(value))
            .ok_or_else(|| {
                ToolError::new(
                    "INVALID_ARGS",
                    format!("limit must be an integer from 1 to {}", MAX_PAGE_LIMIT),
                )
            })?,
        Some(_) => {
            return Err(ToolError::new(
                "INVALID_ARGS",
                format!("limit must be an integer from 1 to {}", MAX_PAGE_LIMIT),
            ));
        }
    };
    let offset = match arguments.get("offset") {
        None | Some(Value::Null) => 0u32,
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| {
                ToolError::new("INVALID_ARGS", "offset must be a non-negative safe integer")
            })?,
        Some(_) => {
            return Err(ToolError::new(
                "INVALID_ARGS",
                "offset must be a non-negative safe integer",
            ));
        }
    };
    Ok((limit, offset))
}

fn page_slice<T>(items: Vec<T>, offset: u32, limit: u32) -> Vec<T> {
    items
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .collect()
}

/// The `list_workspace` tool.
pub struct ListWorkspaceTool {
    tools: Arc<SessionQueryTools>,
}

impl ListWorkspaceTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<SessionQueryTools>) -> Self {
        Self { tools }
    }
}

#[async_trait::async_trait]
impl Tool for ListWorkspaceTool {
    fn name(&self) -> &str {
        "list_workspace"
    }

    fn description(&self) -> &str {
        "List workspaces in registry order, including empty workspaces. Returns IDs, titles, paths, \
         and creation and update times."
    }

    fn parameters(&self) -> Value {
        pagination_parameters()
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "array",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "workspace_id": {"type": "string"},
                    "title": {"type": "string"},
                    "path": {"type": "string"},
                    "created_at": {"type": "string", "description": "ISO 8601 creation time."},
                    "updated_at": {"type": "string", "description": "ISO 8601 update time."}
                },
                "required": ["workspace_id", "title", "path", "created_at", "updated_at"]
            }
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (limit, offset) = resolve_page(arguments)?;
        let page = page_slice(self.tools.workspaces.workspaces(), offset, limit);
        let value = Value::Array(
            page.into_iter()
                .map(|workspace| {
                    json!({
                        "workspace_id": workspace.workspace_id,
                        "title": workspace.title,
                        "path": workspace.path,
                        "created_at": iso(workspace.created_at),
                        "updated_at": iso(workspace.updated_at),
                    })
                })
                .collect(),
        );
        let rendered = json_text(&value);
        Ok(ToolOutput::new(value, text_content(&rendered)))
    }
}

/// The `list_session` tool.
pub struct ListSessionTool {
    tools: Arc<SessionQueryTools>,
}

impl ListSessionTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<SessionQueryTools>) -> Self {
        Self { tools }
    }

    fn headers(&self, workspace_id: Option<&str>) -> Result<Vec<SessionPointer>, ToolError> {
        let index = self.tools.index()?;
        match workspace_id {
            None => index.list(u32::MAX, 0).map_err(index_error),
            Some(workspace_id) => {
                let Some(ids) = self.tools.workspaces.session_ids(workspace_id) else {
                    return Err(ToolError::new(
                        "INVALID_ARGS",
                        format!(
                            "workspace_id {} is not registered; use list_workspace to find a workspace",
                            json_text(&Value::String(workspace_id.to_owned()))
                        ),
                    ));
                };
                let mut headers = Vec::new();
                for id in ids {
                    if let Some(header) = index.get(&id).map_err(index_error)? {
                        headers.push(header);
                    }
                }
                Ok(headers)
            }
        }
    }
}

fn index_error(error: crate::SessionQueryError) -> ToolError {
    ToolError::new("SESSION_QUERY_UNAVAILABLE", error.to_string())
}

#[async_trait::async_trait]
impl Tool for ListSessionTool {
    fn name(&self) -> &str {
        "list_session"
    }

    fn description(&self) -> &str {
        "List non-subagent sessions by latest human prompt time, newest first, then by ID. Returns IDs, \
         available titles, and ISO creation and update times. Missing activity metadata uses creation time; \
         unavailable titles are null."
    }

    fn parameters(&self) -> Value {
        let mut parameters = pagination_parameters();
        parameters["properties"]["workspace_id"] = json!({
            "type": "string",
            "description": "Workspace ID from list_workspace. Lists only its member sessions. Omit to list \
                sessions in every workspace and outside all workspaces."
        });
        parameters["properties"]["archived"] = json!({
            "type": "boolean",
            "description": "Return only archived sessions when true, otherwise only unarchived sessions. Defaults to false."
        });
        parameters
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "array",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "session_id": {"type": "string"},
                    "title": {"oneOf": [{"type": "string"}, {"type": "null"}]},
                    "created_at": {"type": "string", "description": "ISO 8601 creation time."},
                    "updated_at": {
                        "type": "string",
                        "description": "ISO 8601 latest human prompt time, or creation time when unavailable."
                    }
                },
                "required": ["session_id", "title", "created_at", "updated_at"]
            }
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (limit, offset) = resolve_page(arguments)?;
        let workspace_id = match arguments.get("workspace_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id.clone()),
            Some(_) => {
                return Err(ToolError::new(
                    "INVALID_ARGS",
                    "workspace_id must be a string",
                ));
            }
        };
        let archived = match arguments.get("archived") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(ToolError::new("INVALID_ARGS", "archived must be a boolean")),
        };
        let headers = self.headers(workspace_id.as_deref())?;
        let mut items: Vec<(String, Option<String>, i64, i64)> = Vec::new();
        for header in headers {
            // Subagent Sessions are excluded from the listing surface. The
            // index records their delegation depth; a zero depth is a root or
            // side-conversation Session, which the listing keeps.
            if header.delegation_depth.unwrap_or(0) > 0 {
                continue;
            }
            if self.tools.metadata.is_archived(&header.id) != archived {
                continue;
            }
            let title = self.tools.metadata.title(&header.id);
            let updated = header.created_at.max(
                u64::try_from(self.tools.metadata.last_prompt_at(&header.id).unwrap_or(0))
                    .unwrap_or(0),
            );
            items.push((
                header.id,
                title,
                i64::try_from(header.created_at).unwrap_or(i64::MAX),
                i64::try_from(updated).unwrap_or(i64::MAX),
            ));
        }
        items.sort_by(|left, right| {
            right
                .3
                .cmp(&left.3)
                .then_with(|| left.0.as_str().cmp(right.0.as_str()))
        });
        let value = Value::Array(
            page_slice(items, offset, limit)
                .into_iter()
                .map(|(session_id, title, created_at, updated_at)| {
                    json!({
                        "session_id": session_id,
                        "title": title,
                        "created_at": iso(created_at),
                        "updated_at": iso(updated_at),
                    })
                })
                .collect(),
        );
        let rendered = json_text(&value);
        Ok(ToolOutput::new(value, text_content(&rendered)))
    }
}

fn pagination_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "limit": {
                "type": "integer",
                "description": format!(
                    "Maximum entries to return, from 1 to {}. Defaults to {}.",
                    MAX_PAGE_LIMIT, DEFAULT_PAGE_LIMIT
                )
            },
            "offset": {
                "type": "integer",
                "description": "Number of matching entries to skip. Defaults to 0."
            }
        }
    })
}

/// The `session_search` tool.
pub struct SessionSearchTool {
    tools: Arc<SessionQueryTools>,
}

impl SessionSearchTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<SessionQueryTools>) -> Self {
        Self { tools }
    }
}

/// One authorized session hit with the strongest matching event.
struct SessionHit {
    header: SessionPointer,
    hit: SearchHit,
}

#[async_trait::async_trait]
impl Tool for SessionSearchTool {
    fn name(&self) -> &str {
        "session_search"
    }

    fn description(&self) -> &str {
        "Search prior sessions in the caller workspace and return the strongest matching event from each session."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Literal full-text query over prior session history."
                },
                "session_ids": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional session ids to include."
                },
                "created_at_from": {
                    "type": "string",
                    "description": "Inclusive timezone-qualified ISO 8601 creation-time lower bound."
                },
                "created_at_to": {
                    "type": "string",
                    "description": "Inclusive timezone-qualified ISO 8601 creation-time upper bound."
                },
                "parent_session_ids": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional direct parent session ids."
                },
                "include_root_sessions": {
                    "type": "boolean",
                    "description": "Include sessions with no parent in the parent filter."
                },
                "availability": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["live", "persisted"]},
                    "description": "Require at least one selected source availability."
                },
                "event_seq_from": {
                    "type": "integer",
                    "description": "Inclusive event sequence lower bound."
                },
                "event_seq_to": {
                    "type": "integer",
                    "description": "Inclusive event sequence upper bound."
                },
                "event_time_from": {
                    "type": "string",
                    "description": "Inclusive timezone-qualified ISO 8601 event-time lower bound."
                },
                "event_time_to": {
                    "type": "string",
                    "description": "Inclusive timezone-qualified ISO 8601 event-time upper bound."
                },
                "event_types": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Event types to include."
                },
                "event_surfaces": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["current", "shadowed", "log-only"]},
                    "description": "Event surfaces to include."
                }
            },
            "required": ["query"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({"type": "string"})
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let query = normalize_query(arguments)?;
        reject_unsupported_filters(arguments)?;
        let creator = context.session_id.clone();
        let caller_cwd = Some(context.working_dir.to_string_lossy().into_owned());
        let session_ids = string_array(arguments, "session_ids")?;
        let parent_ids = string_array(arguments, "parent_session_ids")?;
        let include_roots = match arguments.get("include_root_sessions") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                return Err(ToolError::new(
                    "INVALID_ARGS",
                    "include_root_sessions must be a boolean",
                ));
            }
        };
        let creation = creation_range(arguments)?;
        let seq_from = integer_bound(arguments, "event_seq_from")?;
        let seq_to = integer_bound(arguments, "event_seq_to")?;
        let availability = string_array(arguments, "availability")?;
        if availability
            .as_ref()
            .is_some_and(|values| values.iter().all(|value| value == "live"))
        {
            // The index knows persisted Sessions only; a live-only request
            // matches nothing rather than widening the filter.
            return Ok(search_output("No prior session matches found.".to_owned()));
        }
        let match_query = format!("\"{}\"", query.replace('"', "\"\""));
        let max = usize::try_from(self.tools.max_search_results).unwrap_or(usize::MAX);
        let hits = {
            let index = self.tools.index()?;
            index
                .search(
                    &match_query,
                    u32::try_from(max.saturating_mul(4)).unwrap_or(u32::MAX),
                )
                .map_err(index_error)?
        };
        let mut collected: Vec<SessionHit> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut capped = false;
        for hit in hits {
            if Some(hit.session_id.as_str()) == creator.as_deref() {
                continue;
            }
            if seen.iter().any(|id| id == &hit.session_id) {
                continue;
            }
            let header = {
                let index = self.tools.index()?;
                index.get(&hit.session_id).map_err(index_error)?
            };
            let Some(header) = header else { continue };
            if header.cwd.as_deref() != caller_cwd.as_deref() {
                continue;
            }
            if let Some(ids) = &session_ids
                && !ids.iter().any(|id| id == &header.id)
            {
                continue;
            }
            if let Some((from, to)) = creation {
                let created = i64::try_from(header.created_at).unwrap_or(i64::MAX);
                if created < from || created > to {
                    continue;
                }
            }
            if let Some(parents) = &parent_ids {
                let parent = header.parent_session.as_deref();
                let matched = match parent {
                    Some(parent) => parents.iter().any(|id| id == parent),
                    None => include_roots,
                };
                if !matched {
                    continue;
                }
            }
            if let Some(from) = seq_from
                && hit.seq < from
            {
                continue;
            }
            if let Some(to) = seq_to
                && hit.seq > to
            {
                continue;
            }
            if collected.len() >= max {
                capped = true;
                break;
            }
            seen.push(hit.session_id.clone());
            collected.push(SessionHit { header, hit });
        }
        Ok(search_output(render_session_search(
            &collected,
            &seen,
            self.tools.metadata.as_ref(),
            capped,
        )))
    }
}

fn search_output(text: String) -> ToolOutput {
    let content = text_content(&text);
    ToolOutput::new(Value::String(text), content)
}

fn normalize_query(arguments: &Value) -> Result<String, ToolError> {
    let raw = arguments
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("INVALID_ARGS", "query must be a string"))?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return Err(ToolError::new(
            "SESSION_QUERY_INVALID_QUERY",
            "session-search query must contain non-whitespace text",
        ));
    }
    if collapsed.contains('\0') {
        return Err(ToolError::new(
            "SESSION_QUERY_INVALID_QUERY",
            "session-search query must not contain NUL",
        ));
    }
    Ok(collapsed)
}

/// Filters the index cannot answer are refused with an explicit reason instead
/// of being silently dropped.
fn reject_unsupported_filters(arguments: &Value) -> Result<(), ToolError> {
    for (key, detail) in [
        ("event_time_from", "event time"),
        ("event_time_to", "event time"),
        ("event_types", "event type"),
        ("event_surfaces", "event surface"),
    ] {
        if arguments.get(key).is_some_and(|value| !value.is_null()) {
            return Err(ToolError::new(
                "SESSION_QUERY_UNSUPPORTED_FILTER",
                format!(
                    "this deployment cannot filter by {detail}: the session index stores no event {detail} metadata ({key})"
                ),
            ));
        }
    }
    Ok(())
}

fn string_array(arguments: &Value, key: &str) -> Result<Option<Vec<String>>, ToolError> {
    let value = match arguments.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(value) => value,
    };
    let Some(values) = value.as_array() else {
        return Err(ToolError::new(
            "INVALID_ARGS",
            format!("{key} must be an array"),
        ));
    };
    if values.is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGS",
            format!("{key} must contain at least one value when supplied"),
        ));
    }
    let mut items = Vec::new();
    for value in values {
        let Some(text) = value.as_str() else {
            return Err(ToolError::new(
                "INVALID_ARGS",
                format!("{key} accepts only strings"),
            ));
        };
        items.push(text.to_owned());
    }
    Ok(Some(items))
}

fn integer_bound(arguments: &Value, key: &str) -> Result<Option<u64>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
            ToolError::new(
                "INVALID_ARGS",
                format!("{key} must be a non-negative safe integer"),
            )
        }),
        Some(_) => Err(ToolError::new(
            "INVALID_ARGS",
            format!("{key} must be a non-negative safe integer"),
        )),
    }
}

fn creation_range(arguments: &Value) -> Result<Option<(i64, i64)>, ToolError> {
    let from = parse_timestamp(arguments, "created_at_from")?;
    let to = parse_timestamp(arguments, "created_at_to")?;
    match (from, to) {
        (None, None) => Ok(None),
        (from, to) => {
            let from = from.unwrap_or(i64::MIN);
            let to = to.unwrap_or(i64::MAX);
            if from > to {
                return Err(ToolError::new(
                    "INVALID_ARGS",
                    "session created_at range from must be less than or equal to to",
                ));
            }
            Ok(Some((from, to)))
        }
    }
}

fn parse_timestamp(arguments: &Value, key: &str) -> Result<Option<i64>, ToolError> {
    let Some(value) = arguments.get(key).filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err(ToolError::new(
            "INVALID_ARGS",
            format!("{key} must be an ISO 8601 timestamp with Z or a numeric offset"),
        ));
    };
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|parsed| Some(parsed.timestamp_millis()))
        .map_err(|_| {
            ToolError::new(
                "INVALID_ARGS",
                format!("session {key} range must be a valid ISO 8601 timestamp"),
            )
        })
}

fn render_session_search(
    hits: &[SessionHit],
    authorized: &[String],
    metadata: &dyn SessionMetadata,
    capped: bool,
) -> String {
    if hits.is_empty() {
        return "No prior session matches found.".to_owned();
    }
    let mut lines = vec![format!("Session search results ({}):", hits.len())];
    for (index, hit) in hits.iter().enumerate() {
        let title = metadata
            .title(&hit.header.id)
            .unwrap_or_else(|| "untitled".to_owned());
        let parent = match hit.header.parent_session.as_deref() {
            None => "root".to_owned(),
            Some(parent) if authorized.iter().any(|id| id == parent) => parent.to_owned(),
            Some(_) => "[outside workspace]".to_owned(),
        };
        let surface = match hit.hit.surface {
            1 => "current",
            2 => "shadowed",
            3 => "log-only",
            _ => "unknown",
        };
        lines.push(String::new());
        lines.push(format!(
            "{}. Session {} — {title}",
            index + 1,
            hit.header.id
        ));
        lines.push(format!(
            "   Created: {}",
            iso(i64::try_from(hit.header.created_at).unwrap_or(i64::MAX))
        ));
        lines.push(format!("   Parent: {parent}"));
        lines.push("   Availability: persisted".to_owned());
        lines.push(format!(
            "   Best match: seq {} | {} | {surface} | {}",
            hit.hit.seq,
            hit.hit.event_type,
            iso(hit.hit.time)
        ));
        lines.push(format!("   Snippet: {}", hit.hit.snippet));
    }
    if capped {
        lines.push(String::new());
        lines.push(
            "Result cap reached. Narrow the query or add filters to find additional matches."
                .to_owned(),
        );
    }
    lines.join("\n")
}
