//! Agent identity, lifecycle state, and registry.

#![forbid(unsafe_code)]

use dsh_session::SessionHandle;
use dsh_types::SessionId;
use std::collections::BTreeMap;
use std::fmt;

/// Stable agent identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AgentId(String);

impl AgentId {
    /// Admit one opaque id.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Agent lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    /// Ready for another turn.
    Idle,
    /// Running a turn.
    Busy,
    /// Last turn failed.
    Error,
}

/// One agent and its session.
#[derive(Debug)]
pub struct Agent {
    /// Stable identity.
    pub id: AgentId,
    /// Owning session, shareable with the tools the agent calls.
    pub session: SessionHandle,
    /// Lifecycle state.
    pub status: AgentStatus,
}

impl Agent {
    /// Build a new idle agent.
    #[must_use]
    pub fn new(id: AgentId, session: impl Into<SessionHandle>) -> Self {
        Self {
            id,
            session: session.into(),
            status: AgentStatus::Idle,
        }
    }

    /// Session identity.
    #[must_use]
    pub fn session_id(&self) -> SessionId {
        self.session.header().id
    }
}

/// Agents by id.
#[derive(Default, Debug)]
pub struct AgentRegistry {
    agents: BTreeMap<AgentId, Agent>,
}

impl AgentRegistry {
    /// Create an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert an agent, rejecting a duplicate id.
    pub fn insert(&mut self, agent: Agent) -> Result<(), AgentId> {
        let id = agent.id.clone();
        if self.agents.contains_key(&id) {
            return Err(id);
        }
        self.agents.insert(id, agent);
        Ok(())
    }

    /// Borrow an agent.
    #[must_use]
    pub fn get(&self, id: &AgentId) -> Option<&Agent> {
        self.agents.get(id)
    }

    /// Mutably borrow an agent.
    pub fn get_mut(&mut self, id: &AgentId) -> Option<&mut Agent> {
        self.agents.get_mut(id)
    }

    /// Remove an agent.
    pub fn remove(&mut self, id: &AgentId) -> Option<Agent> {
        self.agents.remove(id)
    }

    /// Ids in stable order.
    #[must_use]
    pub fn ids(&self) -> Vec<AgentId> {
        self.agents.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHeader, SessionStore};

    #[test]
    fn registry_rejects_duplicates() {
        let session = SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1));
        let agent = Agent::new(AgentId::new("a1"), session);
        let mut registry = AgentRegistry::new();
        registry.insert(agent).expect("first");
        let session = SessionStore::new(SessionHeader::new(SessionId::new("s2"), 1));
        let agent = Agent::new(AgentId::new("a1"), session);
        assert!(registry.insert(agent).is_err());
    }
}
