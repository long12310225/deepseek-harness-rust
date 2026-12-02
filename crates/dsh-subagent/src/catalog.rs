//! Parent-owned durable subagent catalog events.
//!
//! Each direct child's identity, mode, label, and reserved name is appended to
//! its parent's Session as a versioned `subagent/catalog` event. Descendant
//! discovery and sibling-name selection read these records, so a child's
//! membership survives independently of any live process state.

use crate::names::is_agent_name;
use dsh_session::{SessionEvent, SessionHandle, SessionHeader};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Catalog payload version emitted by local and external child creation.
pub const SUBAGENT_CATALOG_VERSION: u64 = 3;

/// One direct-child discovery fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogMode {
    /// A terminal run.
    OneShot,
    /// A resumable conversation.
    Continuable,
    /// An external execution with no local Session.
    External,
    /// A historical record whose mode this runtime cannot classify.
    Unknown,
}

impl CatalogMode {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "one-shot" => Some(Self::OneShot),
            "continuable" => Some(Self::Continuable),
            "external" => Some(Self::External),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// Stable wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OneShot => "one-shot",
            Self::Continuable => "continuable",
            Self::External => "external",
            Self::Unknown => "unknown",
        }
    }
}

/// One catalog row of a parent's direct children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentCatalogEntry {
    /// The child's durable Session identity.
    pub id: String,
    /// Creation timestamp retained with the identity.
    pub created_at: u64,
    /// Execution mode recorded for the child.
    pub mode: CatalogMode,
    /// Creation label, when the record carries one.
    pub label: Option<String>,
    /// The child's name, unique among its siblings; absent on historical rows.
    pub name: Option<String>,
}

/// Append one complete direct-child discovery fact to its parent Session.
pub fn establish_catalog_child(
    parent: &SessionHandle,
    child: &SessionHeader,
    label: &str,
    name: &str,
) -> Result<(), dsh_session::SessionFormatError> {
    parent.append(
        "subagent/catalog",
        json!({
            "version": SUBAGENT_CATALOG_VERSION,
            "childId": child.id,
            "childCreatedAt": child.created_at,
            "mode": CatalogMode::Continuable.as_str(),
            "label": label,
            "name": name,
        }),
        None,
        Vec::new(),
    )?;
    Ok(())
}

/// Append one external execution, which owns no local child Session.
pub fn establish_external_catalog_child(
    parent: &SessionHandle,
    child_id: &str,
    label: &str,
    name: &str,
    created_at: u64,
) -> Result<(), dsh_session::SessionFormatError> {
    parent.append(
        "subagent/catalog",
        json!({
            "version": SUBAGENT_CATALOG_VERSION,
            "childId": child_id,
            "childCreatedAt": created_at,
            "mode": CatalogMode::External.as_str(),
            "label": label,
            "name": name,
        }),
        None,
        Vec::new(),
    )?;
    Ok(())
}

/// Collect the catalog rows recorded in one session's events.
///
/// Records this runtime cannot interpret are skipped rather than guessed at;
/// the caller's traversal reports them as diagnostics where discovery requires.
#[must_use]
pub fn catalog_entries(events: &[SessionEvent]) -> Vec<SubagentCatalogEntry> {
    let mut entries = Vec::new();
    for event in events {
        if event.event_type != "subagent/catalog" {
            continue;
        }
        let Some(object) = event.data.as_object() else {
            continue;
        };
        let Some(id) = object.get("childId").and_then(Value::as_str) else {
            continue;
        };
        let mode = match object
            .get("mode")
            .and_then(Value::as_str)
            .and_then(CatalogMode::parse)
        {
            Some(mode) => mode,
            None => CatalogMode::Unknown,
        };
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| is_agent_name(name))
            .map(str::to_owned);
        entries.push(SubagentCatalogEntry {
            id: id.to_owned(),
            created_at: object
                .get("childCreatedAt")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            mode,
            label: object
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned),
            name,
        });
    }
    entries
}

/// Names recorded in one parent's catalog.
#[must_use]
pub fn catalog_names(entries: &[SubagentCatalogEntry]) -> BTreeSet<String> {
    entries
        .iter()
        .filter_map(|entry| entry.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionStore;
    use dsh_types::SessionId;
    use dsh_types::SessionSeq;

    fn event(data: Value) -> SessionEvent {
        SessionEvent {
            seq: SessionSeq::new(0),
            time: 0,
            event_type: "subagent/catalog".to_owned(),
            data,
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: None,
        }
    }

    #[test]
    fn appends_and_reads_catalog_rows() {
        let parent = SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("parent"),
            1,
        )));
        let child = SessionHeader::new(SessionId::new("child-1"), 7);
        establish_catalog_child(&parent, &child, "inspect packages", "agent-1").expect("catalog");
        let events = parent.snapshot().events;
        assert_eq!(
            events[0].data,
            json!({
                "version": 3,
                "childId": "child-1",
                "childCreatedAt": 7,
                "mode": "continuable",
                "label": "inspect packages",
                "name": "agent-1",
            })
        );
        let entries = catalog_entries(&events);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].mode, CatalogMode::Continuable);
        assert_eq!(entries[0].label.as_deref(), Some("inspect packages"));
        assert_eq!(
            catalog_names(&entries),
            BTreeSet::from(["agent-1".to_owned()])
        );
    }

    #[test]
    fn unknown_modes_and_invalid_names_are_kept_as_rows_without_names() {
        let entries = catalog_entries(&[
            event(
                json!({"version": 1, "childId": "a", "childCreatedAt": 1, "mode": "no-such-mode"}),
            ),
            event(
                json!({"version": 3, "childId": "b", "childCreatedAt": 2, "mode": "continuable", "label": "l", "name": "lead"}),
            ),
        ]);
        assert_eq!(entries[0].mode, CatalogMode::Unknown);
        assert_eq!(entries[0].name, None);
        assert_eq!(entries[1].name, None);
        assert_eq!(catalog_names(&entries), BTreeSet::new());
    }
}
