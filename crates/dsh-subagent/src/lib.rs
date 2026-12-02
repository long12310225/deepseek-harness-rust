//! Subagent descriptors and fork/seed session creation.

#![forbid(unsafe_code)]

use dsh_session::{SessionArtifact, SessionFormatError, SessionStore, now_millis};
use dsh_types::SessionId;
use serde_json::json;
use std::collections::BTreeMap;

/// Subagent lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubagentStatus {
    /// Created but not started.
    Pending,
    /// Running a turn.
    Running,
    /// Finished successfully.
    Completed,
    /// Failed or was stopped.
    Failed,
}

/// One subagent descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentDescriptor {
    /// Stable identity.
    pub id: String,
    /// Short label.
    pub label: String,
    /// Model used by the child.
    pub model: String,
    /// Session identity.
    pub session_id: String,
    /// Current state.
    pub status: SubagentStatus,
}

/// Descriptors by id.
#[derive(Default, Debug)]
pub struct SubagentRegistry {
    agents: BTreeMap<String, SubagentDescriptor>,
}

impl SubagentRegistry {
    /// Create an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a descriptor, rejecting duplicate ids.
    pub fn insert(&mut self, descriptor: SubagentDescriptor) -> Result<(), String> {
        if self.agents.contains_key(&descriptor.id) {
            return Err(format!("duplicate subagent {}", descriptor.id));
        }
        self.agents.insert(descriptor.id.clone(), descriptor);
        Ok(())
    }

    /// Update one descriptor's status.
    pub fn set_status(&mut self, id: &str, status: SubagentStatus) -> Result<(), String> {
        let descriptor = self
            .agents
            .get_mut(id)
            .ok_or_else(|| format!("unknown subagent {id}"))?;
        descriptor.status = status;
        Ok(())
    }

    /// List descriptors in id order.
    #[must_use]
    pub fn list(&self) -> Vec<&SubagentDescriptor> {
        self.agents.values().collect()
    }
}

/// Create a child session seeded from a parent prefix.
///
/// The child header records `parentSession`, `isSeeded`, and `seedLength`; the
/// next event is the inherited cut marker `session/end-seed {inherited:true}`.
pub fn fork_session(
    parent: &SessionArtifact,
    child_id: SessionId,
    inherited_event_count: Option<u64>,
) -> Result<SessionStore, SessionFormatError> {
    let total = parent.events.len() as u64;
    let cut = inherited_event_count.unwrap_or(total).min(total);
    let time = now_millis();
    let mut header = dsh_session::SessionHeader::new(child_id, time);
    header.parent_session = Some(parent.header.id.clone());
    header.is_seeded = true;
    header.seed_length = Some(cut);
    header.delegation_depth = parent.header.delegation_depth.saturating_add(1);
    header.cwd = parent.header.cwd.clone();
    header.origin = parent.header.origin.clone();
    header.agent_preset = parent.header.agent_preset.clone();
    let mut store = SessionStore::new(header);
    for event in parent.events.iter().take(cut as usize) {
        store.append_at(
            event.event_type.clone(),
            event.time,
            event.data.clone(),
            event.surface_op,
            event.source_event_seqs.clone(),
        )?;
    }
    store.append_at(
        "session/end-seed",
        time,
        json!({"inherited": true}),
        None,
        Vec::new(),
    )?;
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionArtifact;
    use std::fs;

    fn fixture() -> SessionArtifact {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../compat/fixtures/sessions/text-turn/session.v1.jsonl");
        let text = fs::read_to_string(path).expect("fixture");
        SessionArtifact::read_jsonl(&text).expect("reads")
    }

    #[test]
    fn forks_a_seeded_child() {
        let parent = fixture();
        let cut = 3u64;
        let child = fork_session(&parent, SessionId::new("child"), Some(cut)).expect("fork");
        let artifact = child.artifact();
        assert_eq!(
            artifact.header.parent_session.as_ref().unwrap().as_str(),
            parent.header.id.as_str()
        );
        assert!(artifact.header.is_seeded);
        assert_eq!(artifact.header.seed_length, Some(cut));
        assert_eq!(
            artifact.header.delegation_depth,
            parent.header.delegation_depth + 1
        );
        assert_eq!(artifact.events[cut as usize].event_type, "session/end-seed");
        assert_eq!(artifact.events[cut as usize].data["inherited"], true);
    }

    #[test]
    fn registry_rejects_duplicates() {
        let mut registry = SubagentRegistry::new();
        let descriptor = SubagentDescriptor {
            id: "a".to_owned(),
            label: "A".to_owned(),
            model: "m".to_owned(),
            session_id: "s".to_owned(),
            status: SubagentStatus::Pending,
        };
        registry.insert(descriptor.clone()).expect("first");
        assert!(registry.insert(descriptor).is_err());
    }
}
