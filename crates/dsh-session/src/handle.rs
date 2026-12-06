//! A cloneable handle to one mutable session log.
//!
//! The agent loop, tool execution, and persistence all need the same session.
//! A [`SessionHandle`] shares the owning [`SessionStore`] behind a mutex, so a
//! tool can append its own event without owning the store. Every operation is
//! synchronous and returns detached values; a lock is never held across an
//! `await` point.

use crate::{
    SessionArtifact, SessionEvent, SessionFormatError, SessionHeader, SessionPersist, SessionSeq,
    SessionStore, SurfaceOp,
};
use dsh_types::Message;
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard};

/// Cloneable shared access to the session log owned by one agent.
#[derive(Clone, Debug)]
pub struct SessionHandle {
    inner: Arc<Mutex<SessionStore>>,
    persist: Option<Arc<dyn SessionPersist>>,
}

impl SessionHandle {
    /// Take ownership of a store and share it through the handle.
    #[must_use]
    pub fn new(store: SessionStore) -> Self {
        Self {
            inner: Arc::new(Mutex::new(store)),
            persist: None,
        }
    }

    /// Take ownership of a store and mirror every append to a durable sink.
    #[must_use]
    pub fn with_persist(store: SessionStore, persist: Arc<dyn SessionPersist>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(store)),
            persist: Some(persist),
        }
    }

    /// Rewrite the durable log from the current in-memory artifact.
    pub fn persist_current(&self) {
        let store = self.lock();
        if let Some(persist) = &self.persist {
            persist.replace(store.artifact());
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
        let mut store = self.lock();
        let event = store.append(event_type, data, surface_op, source_event_seqs)?;
        if let Some(persist) = &self.persist {
            persist.append(&store.artifact().header, &event);
        }
        Ok(event)
    }

    /// Append one ignorable event, the shape a plugin record uses.
    pub fn append_ignorable(
        &self,
        event_type: impl Into<String>,
        data: Value,
    ) -> Result<SessionEvent, SessionFormatError> {
        let mut store = self.lock();
        let event = store.append_ignorable(event_type, data)?;
        if let Some(persist) = &self.persist {
            persist.append(&store.artifact().header, &event);
        }
        Ok(event)
    }

    /// Append a user message with an `append` surface operation.
    pub fn append_user_message(
        &self,
        id: impl Into<String>,
        content: Vec<Value>,
        source: Value,
    ) -> Result<SessionEvent, SessionFormatError> {
        let mut store = self.lock();
        let event = store.append_user_message(id, content, source)?;
        if let Some(persist) = &self.persist {
            persist.append(&store.artifact().header, &event);
        }
        Ok(event)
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

    /// Number of surface replacements in the log.
    #[must_use]
    pub fn surface_generation(&self) -> u64 {
        self.lock().surface_generation()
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
        let mut current = self.lock();
        *current = store;
        if let Some(persist) = &self.persist {
            persist.replace(current.artifact());
        }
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

    #[derive(Debug, Default)]
    struct RecordingPersist {
        events: Mutex<Vec<String>>,
        rewrites: Mutex<usize>,
    }

    impl SessionPersist for RecordingPersist {
        fn append(&self, _header: &SessionHeader, event: &SessionEvent) {
            self.events
                .lock()
                .expect("events")
                .push(event.event_type.clone());
        }

        fn replace(&self, _artifact: &SessionArtifact) {
            *self.rewrites.lock().expect("rewrites") += 1;
        }
    }

    #[test]
    fn mirrors_appends_and_rewrites_to_the_persister() {
        let persist = Arc::new(RecordingPersist::default());
        let handle = SessionHandle::with_persist(
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
            persist.clone(),
        );
        handle
            .append("todo/write", json!({"todos": []}), None, Vec::new())
            .expect("append");
        handle
            .append_ignorable("plugin/note", json!({"x": 1}))
            .expect("append");
        assert_eq!(
            *persist.events.lock().expect("events"),
            vec!["todo/write", "plugin/note"]
        );
        handle.persist_current();
        assert_eq!(*persist.rewrites.lock().expect("rewrites"), 1);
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
