//! A cloneable handle to one mutable session log.
//!
//! The agent loop, tool execution, and persistence all need the same session.
//! A [`SessionHandle`] shares the owning [`SessionStore`] behind a mutex, so a
//! tool can append its own event without owning the store. Every operation is
//! synchronous and returns detached values; a lock is never held across an
//! `await` point.

use crate::{
    SessionArtifact, SessionEvent, SessionFormatError, SessionHeader, SessionSeq, SessionStore,
    SurfaceOp,
};
use dsh_types::Message;
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard};

/// Cloneable shared access to the session log owned by one agent.
#[derive(Clone, Debug)]
pub struct SessionHandle {
    inner: Arc<Mutex<SessionStore>>,
}

impl SessionHandle {
    /// Take ownership of a store and share it through the handle.
    #[must_use]
    pub fn new(store: SessionStore) -> Self {
        Self {
            inner: Arc::new(Mutex::new(store)),
        }
    }

    /// Lock the store, recovering the data from a poisoned lock.
    fn lock(&self) -> MutexGuard<'_, SessionStore> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Append one event, assigning `seq` and a monotonic `time`.
    pub fn append(
        &self,
        event_type: impl Into<String>,
        data: Value,
        surface_op: Option<SurfaceOp>,
        source_event_seqs: Vec<u64>,
    ) -> Result<SessionEvent, SessionFormatError> {
        self.lock()
            .append(event_type, data, surface_op, source_event_seqs)
    }

    /// Append one ignorable event, the shape a plugin record uses.
    pub fn append_ignorable(
        &self,
        event_type: impl Into<String>,
        data: Value,
    ) -> Result<SessionEvent, SessionFormatError> {
        self.lock().append_ignorable(event_type, data)
    }

    /// Append a user message with an `append` surface operation.
    pub fn append_user_message(
        &self,
        id: impl Into<String>,
        content: Vec<Value>,
        source: Value,
    ) -> Result<SessionEvent, SessionFormatError> {
        self.lock().append_user_message(id, content, source)
    }

    /// Next sequence number.
    #[must_use]
    pub fn next_seq(&self) -> SessionSeq {
        self.lock().next_seq()
    }

    /// Detached copy of the complete current log.
    #[must_use]
    pub fn snapshot(&self) -> SessionArtifact {
        self.lock().artifact().clone()
    }

    /// Copy of the storage header.
    #[must_use]
    pub fn header(&self) -> SessionHeader {
        self.lock().artifact().header.clone()
    }

    /// The data of the latest event of one type, when the log has one.
    #[must_use]
    pub fn latest_event_data(&self, event_type: &str) -> Option<serde_json::Value> {
        self.lock()
            .artifact()
            .events
            .iter()
            .rev()
            .find(|event| event.event_type == event_type)
            .map(|event| event.data.clone())
    }

    /// Derive model-visible messages.
    #[must_use]
    pub fn derive_messages(&self) -> Vec<Message> {
        self.lock().derive_messages()
    }

    /// Replace the shared log wholesale.
    ///
    /// This is the commit half of a boundary rewrite: a service takes
    /// [`Self::snapshot`], rewrites a [`SessionStore`] built from it, and
    /// publishes the result so every clone of the handle keeps the same
    /// identity. Only the turn's single writer may call it, at a point where no
    /// other clone can append between the snapshot and this call, because the
    /// replacement overwrites concurrent appends.
    pub fn replace(&self, store: SessionStore) {
        *self.lock() = store;
    }
}

impl From<SessionStore> for SessionHandle {
    fn from(store: SessionStore) -> Self {
        Self::new(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::SessionId;
    use serde_json::json;

    #[test]
    fn shares_one_log_between_clones() {
        let handle = SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("s1"),
            1,
        )));
        let writer = handle.clone();
        writer
            .append("todo/write", json!({"todos": []}), None, Vec::new())
            .expect("append");
        assert_eq!(handle.snapshot().events.len(), 1);
        assert_eq!(handle.next_seq().get(), 1);
        assert_eq!(handle.header().id, SessionId::new("s1"));
        assert!(handle.derive_messages().is_empty());
    }

    #[test]
    fn replace_publishes_one_rewrite_to_every_clone() {
        let handle = SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("s1"),
            1,
        )));
        writer_appends(&handle);
        let mut store = SessionStore::from_artifact(handle.snapshot());
        store
            .append(
                "compaction/prune",
                json!({"shadowedSeqs": [0]}),
                None,
                Vec::new(),
            )
            .expect("append");
        handle.replace(store);
        assert_eq!(handle.snapshot().events.len(), 2);
        assert_eq!(handle.next_seq().get(), 2);
        assert_eq!(handle.snapshot().events[1].event_type, "compaction/prune");
    }

    fn writer_appends(handle: &SessionHandle) {
        handle
            .append("tool/result", json!({"text": "x"}), None, Vec::new())
            .expect("append");
    }
}
