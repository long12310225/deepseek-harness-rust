//! In-process Session source the browser fixture reads and prompts.
//!
//! `dsh-web` ships two sources: a durable directory and an in-memory store that
//! only appends the user message. A browser fixture needs the third
//! combination — live in-process Sessions whose prompts actually run a turn —
//! so this source owns one `SessionHandle` per Session and hands the prompt to
//! the turn runner.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use dsh_session::{SessionArtifact, SessionHandle, SessionHeader, SessionStore};
use dsh_types::SessionId;
use dsh_web::{PromptRequest, SessionFailure, SessionSource, SessionSummary, summary_of};
use serde_json::{Map, Value, json};

use crate::args::Args;
use crate::live::{self, TurnRunner};

/// Live Sessions served by one fixture host.
pub struct LiveSessions {
    sessions: Mutex<HashMap<String, SessionHandle>>,
    runner: Option<Arc<TurnRunner>>,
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
    pub fn new(runner: Option<Arc<TurnRunner>>, seed: Option<&str>) -> Result<Self, String> {
        let source = Self {
            sessions: Mutex::new(HashMap::new()),
            runner,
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

    /// Publish later appended events on the host's hub.
    pub fn attach(&self, hub: Arc<dsh_web::EventHub>) {
        if let Some(runner) = &self.runner {
            runner.attach(hub);
        }
    }

    /// The handle for one Session, created when the host has not opened it yet.
    fn handle(&self, session_id: &str) -> SessionHandle {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions
            .entry(session_id.to_owned())
            .or_insert_with(|| {
                let mut header =
                    SessionHeader::new(SessionId::new(session_id), dsh_session::now_millis());
                header.cwd = std::env::current_dir()
                    .ok()
                    .map(|cwd| cwd.to_string_lossy().into_owned());
                SessionHandle::new(SessionStore::new(header))
            })
            .clone()
    }

    /// Existing handle, or the oracle's conflict failure for an unknown Session.
    fn existing(&self, session_id: &str) -> Result<SessionHandle, SessionFailure> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(session_id).cloned().ok_or_else(|| {
            SessionFailure::new(
                "session/conflict",
                format!("session {session_id:?} has no readable log"),
                json!({ "sessionId": session_id }),
            )
        })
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
        summaries.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        Ok(summaries)
    }

    fn artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure> {
        Ok(self.existing(session_id)?.snapshot())
    }

    fn flush(&self, session_id: &str) -> Result<(), SessionFailure> {
        // The live log is already in memory, but an unknown Session still
        // fails here exactly as the oracle's pre-read flush does.
        self.existing(session_id)?;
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
                let cursor = live::cursor_of(&handle);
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
                Ok(Some(event))
            }
        }
    }
}

/// Open the source described by one invocation.
///
/// # Errors
///
/// Returns the seeded-Session diagnostic.
pub fn open(args: &Args) -> Result<Arc<LiveSessions>, String> {
    let runner = TurnRunner::new(args)?.map(Arc::new);
    Ok(Arc::new(LiveSessions::new(
        runner,
        args.seed_session.as_deref(),
    )?))
}
