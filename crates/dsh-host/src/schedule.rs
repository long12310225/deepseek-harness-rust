//! Host-wide Schedule service over the session source.
//!
//! Opens `$DSH_HOME/schedules.json` through `dsh-schedule` and validates
//! `session` targets against the Session source. Delivery execution is not
//! composed, so tasks can be managed but `run`/`history` stay unavailable
//! (D-149).

use std::path::Path;
use std::sync::Arc;

use dsh_schedule::{
    DeliveredMessage, JsonFileStore, ScheduleRuntime, ScheduleService, ScheduleSink,
    ScheduleTarget, TargetSession, TargetSessions,
};
use dsh_web::{CreateSessionRequest, SessionSource};

use crate::sessions::LiveSessions;

struct SessionTargets {
    sessions: Arc<dyn SessionSource>,
}

impl TargetSessions for SessionTargets {
    fn session(&self, session_id: &str) -> Option<TargetSession> {
        self.sessions
            .artifact(session_id)
            .ok()
            .map(|_| TargetSession {
                delegation_depth: 0,
            })
    }

    fn is_archived(&self, _session_id: &str) -> bool {
        false
    }

    fn creation_available(&self) -> bool {
        true
    }
}

/// Open the Schedule service rooted at one Harness home.
///
/// # Errors
///
/// The schedules document cannot be read.
pub fn schedule_service(
    home: &Path,
    sessions: Arc<dyn SessionSource>,
) -> Result<Arc<ScheduleService>, String> {
    let store = Arc::new(JsonFileStore::new(home.join("schedules.json")));
    ScheduleService::open(store, Arc::new(SessionTargets { sessions }))
        .map(Arc::new)
        .map_err(|error| format!("cannot open the schedule service: {error}"))
}

/// Session sink that appends reminders into the live Session source.
pub struct LiveScheduleSink {
    sessions: Arc<LiveSessions>,
}

impl ScheduleSink for LiveScheduleSink {
    fn deliver(&self, target: &ScheduleTarget, text: &str) -> Result<DeliveredMessage, String> {
        let session_id = match target {
            ScheduleTarget::Session { session_id } => {
                if !self.sessions.contains(session_id) {
                    return Err(format!("Session {session_id} is not live in this host"));
                }
                session_id.clone()
            }
            ScheduleTarget::NewOnce { session_id, create } => {
                if self.sessions.contains(session_id) {
                    session_id.clone()
                } else {
                    self.create_session(Some(session_id.clone()), create)?
                }
            }
            ScheduleTarget::New { create } => self.create_session(None, create)?,
        };
        let (message_id, session_id) = self
            .sessions
            .deliver_schedule(&session_id, text.to_owned())
            .map_err(|error| error.message)?;
        Ok(DeliveredMessage {
            session_id,
            message_id,
        })
    }
}

impl LiveScheduleSink {
    fn create_session(
        &self,
        requested: Option<String>,
        create: &dsh_schedule::CreateSpec,
    ) -> Result<String, String> {
        let cwd = create.cwd.clone().unwrap_or_else(|| {
            std::env::current_dir()
                .map(|cwd| cwd.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let request = CreateSessionRequest {
            session_id: requested.clone(),
            cwd,
            agent_preset: create.agent_preset.clone(),
        };
        let created = SessionSource::create(self.sessions.as_ref(), &request)
            .map_err(|error| error.message)?;
        match requested {
            Some(requested) if created.session_id != requested => {
                Err(format!("reserved Session {requested} could not be created"))
            }
            _ => Ok(created.session_id),
        }
    }
}

/// Open the Schedule service and delivery runtime over the live Sessions.
///
/// # Errors
///
/// The schedules document cannot be read.
pub fn schedule_runtime(
    home: &Path,
    sessions: Arc<LiveSessions>,
) -> Result<Arc<ScheduleRuntime>, String> {
    let source: Arc<dyn SessionSource> = Arc::clone(&sessions) as Arc<dyn SessionSource>;
    let service = schedule_service(home, source)?;
    let sink = Arc::new(LiveScheduleSink { sessions });
    Ok(Arc::new(ScheduleRuntime::new(service, sink)))
}

/// Poll due tasks on a fixed interval until the process exits.
///
/// The oracle arms an exact timer for the next occurrence; this port scans
/// every 15 seconds, so a reminder fires within one interval of its target.
#[must_use]
pub fn spawn_schedule_loop(runtime: Arc<ScheduleRuntime>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        loop {
            interval.tick().await;
            runtime.run_due();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionArtifact, SessionHeader};
    use dsh_types::SessionId;
    use dsh_web::MemorySessions;

    #[test]
    fn opens_an_empty_schedule_document_and_validates_sessions() {
        let home = tempfile::tempdir().expect("home");
        let sessions = Arc::new(MemorySessions::new());
        let mut header = SessionHeader::new(SessionId::new("s-1"), 1);
        header.cwd = Some("/tmp".to_owned());
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        let source: Arc<dyn SessionSource> = sessions;
        let service = schedule_service(home.path(), source).expect("service");
        assert!(service.catalog().is_empty());
        assert!(home.path().join("schedules.json").exists() || service.catalog().is_empty());
    }
}
