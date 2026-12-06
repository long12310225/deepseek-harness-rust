//! Owner-scoped terminal sessions over pluggable backends.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use crate::{
    TerminalBackend, TerminalBackendSession, TerminalError, TerminalReadRequest,
    TerminalReadResult, TerminalSendOperation, TerminalSendRequest, TerminalSessionId,
    TerminalSessionStatus, TerminalSignal, TerminalSignalResult, TerminalSnapshot,
    TerminalSpawnSpec,
};

struct SessionEntry {
    owner: String,
    name: Option<String>,
    backend_type: String,
    session: Arc<dyn TerminalBackendSession>,
}

/// The terminal service: one session per owner allocation, keyed by a
/// registry-issued id.
#[derive(Default)]
pub struct TerminalService {
    backends: Mutex<HashMap<String, Arc<dyn TerminalBackend>>>,
    sessions: Mutex<HashMap<TerminalSessionId, SessionEntry>>,
    counter: Mutex<u64>,
}

impl std::fmt::Debug for TerminalService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .sessions
            .lock()
            .map(|sessions| sessions.len())
            .unwrap_or(0);
        formatter
            .debug_struct("TerminalService")
            .field("sessions", &count)
            .finish_non_exhaustive()
    }
}

impl TerminalService {
    /// Create an empty service.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one backend type.
    ///
    /// # Errors
    ///
    /// Returns a message when the type name is empty or already registered.
    pub fn register_backend(&self, backend: Arc<dyn TerminalBackend>) -> Result<(), String> {
        let name = backend.backend_type().to_owned();
        if name.trim().is_empty() {
            return Err("terminal backend type must be non-empty".to_owned());
        }
        let mut backends = self
            .backends
            .lock()
            .map_err(|_| "terminal backend registry poisoned".to_owned())?;
        if backends.contains_key(&name) {
            return Err(format!("terminal backend \"{name}\" is already registered"));
        }
        backends.insert(name, backend);
        Ok(())
    }

    /// Allocate one session for `owner`.
    ///
    /// # Errors
    ///
    /// Returns `TERMINAL_BACKEND_UNAVAILABLE` for an unknown backend, or the
    /// backend's own coded failure.
    pub fn spawn(
        &self,
        owner: &str,
        spec: &TerminalSpawnSpec,
        signal: &CancellationToken,
    ) -> Result<TerminalSessionId, TerminalError> {
        self.spawn_session(owner, spec, signal).map(|(id, _)| id)
    }

    /// Allocate one session and return its publication snapshot.
    ///
    /// # Errors
    ///
    /// Returns `TERMINAL_BACKEND_UNAVAILABLE` for an unknown backend, or the
    /// backend's own coded failure.
    pub fn spawn_session(
        &self,
        owner: &str,
        spec: &TerminalSpawnSpec,
        signal: &CancellationToken,
    ) -> Result<(TerminalSessionId, TerminalSnapshot), TerminalError> {
        let backend = self
            .backends
            .lock()
            .ok()
            .and_then(|backends| backends.get(&spec.backend_type).cloned())
            .ok_or_else(|| {
                TerminalError::new(
                    "TERMINAL_BACKEND_UNAVAILABLE",
                    format!(
                        "no terminal backend \"{}\" is registered",
                        spec.backend_type
                    ),
                )
            })?;
        let session = backend.spawn(spec, signal)?;
        let id = {
            let mut counter = self
                .counter
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *counter += 1;
            format!("term-{counter}")
        };
        let snapshot = TerminalSnapshot {
            session_id: id.clone(),
            owner: owner.to_owned(),
            name: spec.name.clone(),
            backend_type: spec.backend_type.clone(),
            pid: session.pid(),
            status: session.status(),
        };
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.insert(
                id.clone(),
                SessionEntry {
                    owner: owner.to_owned(),
                    name: spec.name.clone(),
                    backend_type: spec.backend_type.clone(),
                    session,
                },
            );
        }
        Ok((id, snapshot))
    }

    /// Sessions this owner can see.
    #[must_use]
    pub fn list(&self, owner: &str) -> Vec<TerminalSnapshot> {
        let Ok(sessions) = self.sessions.lock() else {
            return Vec::new();
        };
        let mut rows: Vec<TerminalSnapshot> = sessions
            .iter()
            .filter(|(_, entry)| entry.owner == owner)
            .map(|(id, entry)| TerminalSnapshot {
                session_id: id.clone(),
                owner: entry.owner.clone(),
                name: entry.name.clone(),
                backend_type: entry.backend_type.clone(),
                pid: entry.session.pid(),
                status: entry.session.status(),
            })
            .collect();
        rows.sort_by(|left, right| left.session_id.cmp(&right.session_id));
        rows
    }

    /// The backend type of one session.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn backend_type(&self, owner: &str, id: &str) -> Result<String, TerminalError> {
        Ok(self.expect(owner, id)?.backend_type.clone())
    }

    /// Read one scrollback page.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn read(
        &self,
        owner: &str,
        id: &str,
        request: TerminalReadRequest,
    ) -> Result<TerminalReadResult, TerminalError> {
        Ok(self.expect(owner, id)?.session.read(request))
    }

    /// Send text and obtain the operation whose `done` waits for readiness.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session, or when the
    /// session cannot accept input.
    pub fn start_send(
        &self,
        owner: &str,
        id: &str,
        request: &TerminalSendRequest,
    ) -> Result<TerminalSendOperation, TerminalError> {
        let entry = self.expect(owner, id)?;
        let started = entry.session.total_bytes();
        entry.session.write(&request.text, request.submit)?;
        Ok(TerminalSendOperation::new(
            entry.session.clone(),
            started,
            request.signal.clone(),
        ))
    }

    /// Close one session.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn kill(&self, owner: &str, id: &str, reason: &str) -> Result<(), TerminalError> {
        self.kill_owned(owner, id, reason).map(|_| ())
    }

    /// Absolute byte count of everything one session produced.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn total_bytes(&self, owner: &str, id: &str) -> Result<u64, TerminalError> {
        Ok(self.expect(owner, id)?.session.total_bytes())
    }

    /// Retained text produced after `from_byte`.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn text_since(
        &self,
        owner: &str,
        id: &str,
        from_byte: u64,
    ) -> Result<String, TerminalError> {
        Ok(self.expect(owner, id)?.session.text_since(from_byte))
    }

    /// Raw terminal byte count with ANSI controls preserved.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn raw_total_bytes(&self, owner: &str, id: &str) -> Result<u64, TerminalError> {
        Ok(self.expect(owner, id)?.session.raw_total_bytes())
    }

    /// Raw terminal output after `from_byte`, with ANSI controls preserved.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn raw_since(
        &self,
        owner: &str,
        id: &str,
        from_byte: u64,
    ) -> Result<String, TerminalError> {
        Ok(self.expect(owner, id)?.session.raw_since(from_byte))
    }

    /// Close one session and report whether it was still live.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session.
    pub fn kill_owned(&self, owner: &str, id: &str, reason: &str) -> Result<bool, TerminalError> {
        let entry = self.expect(owner, id)?;
        entry.session.close(reason);
        let removed = if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(id).is_some()
        } else {
            false
        };
        Ok(removed)
    }

    /// Deliver one allowed signal to a session's foreground process group.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session, or when the
    /// backend cannot signal it.
    pub fn signal(
        &self,
        owner: &str,
        id: &str,
        signal: TerminalSignal,
    ) -> Result<TerminalSignalResult, TerminalError> {
        self.expect(owner, id)?.session.signal(signal)
    }

    /// Resize one session's terminal.
    ///
    /// # Errors
    ///
    /// Returns a coded failure for an unknown or foreign session, or when the
    /// backend cannot resize it (`TERMINAL_RESIZE_UNSUPPORTED`).
    pub fn resize(&self, owner: &str, id: &str, cols: u16, rows: u16) -> Result<(), TerminalError> {
        self.expect(owner, id)?.session.resize(cols, rows)
    }

    /// The lifecycle status of one session, if this owner may see it.
    #[must_use]
    pub fn status(&self, owner: &str, id: &str) -> Option<TerminalSessionStatus> {
        self.expect(owner, id)
            .ok()
            .map(|entry| entry.session.status())
    }

    /// Close every session and release all terminals.
    pub fn dispose(&self) {
        let sessions: Vec<(TerminalSessionId, SessionEntry)> = self
            .sessions
            .lock()
            .map(|mut sessions| sessions.drain().collect())
            .unwrap_or_default();
        for (_, entry) in sessions {
            entry.session.close("terminal service disposed");
        }
    }

    fn expect(&self, owner: &str, id: &str) -> Result<SessionRef, TerminalError> {
        let sessions = self.sessions.lock().map_err(|_| {
            TerminalError::new("TERMINAL_UNAVAILABLE", "the terminal registry is poisoned")
        })?;
        let entry = sessions.get(id).ok_or_else(|| {
            TerminalError::new(
                "TERMINAL_NOT_FOUND",
                format!("unknown terminal session {id}"),
            )
        })?;
        if entry.owner != owner {
            return Err(TerminalError::new(
                "TERMINAL_FOREIGN_SESSION",
                format!("terminal session {id} belongs to another owner"),
            ));
        }
        Ok(SessionRef {
            session: entry.session.clone(),
            backend_type: entry.backend_type.clone(),
        })
    }
}

struct SessionRef {
    session: Arc<dyn TerminalBackendSession>,
    backend_type: String,
}
