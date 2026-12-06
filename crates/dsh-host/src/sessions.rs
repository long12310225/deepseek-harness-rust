//! Live in-process Sessions whose prompts run one turn through a host runner.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use dsh_session::{SessionArtifact, SessionHandle, SessionHeader, SessionStore};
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
        let source = Self {
            sessions: Mutex::new(HashMap::new()),
            runner,
            hub: Mutex::new(None),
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
        if let Some(requested) = &request.session_id
            && let Some(handle) = sessions.get(requested)
            && handle.snapshot().events.is_empty()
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
        header.agent_preset = request.agent_preset.clone();
        sessions.insert(
            session_id.clone(),
            SessionHandle::new(SessionStore::new(header)),
        );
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
            .snapshot();
        let new_id = uuid::Uuid::new_v4().to_string();
        let child =
            dsh_web::fork_artifact(&source, &new_id, at_seq, origin, dsh_session::now_millis())?;
        sessions.insert(
            new_id.clone(),
            SessionHandle::new(SessionStore::from_artifact(child)),
        );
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
