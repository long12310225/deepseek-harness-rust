//! Model-facing agent names.
//!
//! Each child's name is unique among its creator's children. A member's full
//! name is the slash-separated path of names from the root, whose own name is
//! `lead`; a member with an unnamed link in its ancestry is addressed by its
//! Session id instead.

use crate::error::{SubagentError, SubagentErrorCode, SubagentOutcome};
use std::collections::{BTreeMap, BTreeSet};

/// The root agent's fixed name; no child may take it.
pub const ROOT_AGENT_NAME: &str = "lead";

/// Whether `value` is a valid child name segment.
///
/// One lower-case segment of 1-32 letters, digits, or hyphens starting with a
/// letter, other than [`ROOT_AGENT_NAME`]; the 32-character bound keeps a
/// 36-character UUID from matching.
#[must_use]
pub fn is_agent_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    if !characters.all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    }) {
        return false;
    }
    value != ROOT_AGENT_NAME
}

/// Append a child's name to its creator's path.
///
/// The root's path is the empty string; `None` means an ancestor below the root
/// has no name, so the child has no addressable path either.
#[must_use]
pub fn join_agent_path(parent_path: Option<&str>, name: Option<&str>) -> Option<String> {
    let parent_path = parent_path?;
    let name = name?;
    if parent_path.is_empty() {
        Some(name.to_owned())
    } else {
        Some(format!("{parent_path}/{name}"))
    }
}

/// Select the model-facing name of one tree member.
#[must_use]
pub fn agent_address(path: Option<&str>, id: &str) -> String {
    match path {
        Some("") => ROOT_AGENT_NAME.to_owned(),
        Some(path) => path.to_owned(),
        None => id.to_owned(),
    }
}

/// Remove the last name from a descendant path; the root's path is empty.
#[must_use]
pub fn parent_agent_path(path: &str) -> String {
    match path.rfind('/') {
        Some(separator) => path[..separator].to_owned(),
        None => String::new(),
    }
}

/// Names claimed by in-flight creations, keyed by the exact live creator.
#[derive(Debug, Default)]
pub struct SiblingNameReservations {
    pending: BTreeMap<String, BTreeSet<String>>,
}

impl SiblingNameReservations {
    /// Create empty reservations.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim a name before startup awaits, so concurrent siblings cannot share it.
    ///
    /// An omitted `requested` selects the first free `agent-N`.
    pub fn reserve(
        &mut self,
        parent_id: &str,
        committed: &BTreeSet<String>,
        requested: Option<&str>,
    ) -> SubagentOutcome<String> {
        let pending = self.pending.entry(parent_id.to_owned()).or_default();
        let taken = |name: &str| committed.contains(name) || pending.contains(name);
        let name = match requested {
            None => {
                let mut ordinal = 1u64;
                while taken(&format!("agent-{ordinal}")) {
                    ordinal += 1;
                }
                format!("agent-{ordinal}")
            }
            Some(requested) => {
                if !is_agent_name(requested) {
                    return Err(SubagentError::new(
                        SubagentErrorCode::InvalidAgentName,
                        format!(
                            "agent name {} is invalid; use 1-32 lower-case letters, digits, or hyphens \
                             starting with a letter, other than \"{ROOT_AGENT_NAME}\"",
                            quote(requested)
                        ),
                    ));
                }
                if taken(requested) {
                    return Err(SubagentError::new(
                        SubagentErrorCode::DuplicateAgentName,
                        format!(
                            "agent name {} is already used by another subagent you created; choose another name",
                            quote(requested)
                        ),
                    ));
                }
                requested.to_owned()
            }
        };
        pending.insert(name.clone());
        Ok(name)
    }

    /// Return one claimed name to the pool; repeated releases are harmless.
    pub fn release(&mut self, parent_id: &str, name: &str) {
        let Some(pending) = self.pending.get_mut(parent_id) else {
            return;
        };
        pending.remove(name);
        if pending.is_empty() {
            self.pending.remove(parent_id);
        }
    }
}

/// Render one JSON string exactly as the oracle's `JSON.stringify` does for the
/// strings this crate quotes: a double-quoted value with `"` and `\` escaped.
#[must_use]
pub fn quote(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_oracle_rule() {
        assert!(is_agent_name("a"));
        assert!(is_agent_name("reviewer-2"));
        assert!(!is_agent_name("lead"));
        assert!(!is_agent_name("Lead"));
        assert!(!is_agent_name("-a"));
        assert!(!is_agent_name("a_b"));
        assert!(!is_agent_name(&"a".repeat(33)));
        assert!(is_agent_name(&"a".repeat(32)));
    }

    #[test]
    fn paths_compose_and_split() {
        assert_eq!(join_agent_path(Some(""), Some("a")), Some("a".to_owned()));
        assert_eq!(
            join_agent_path(Some("a"), Some("b")),
            Some("a/b".to_owned())
        );
        assert_eq!(join_agent_path(None, Some("b")), None);
        assert_eq!(join_agent_path(Some("a"), None), None);
        assert_eq!(agent_address(Some(""), "s1"), "lead");
        assert_eq!(agent_address(Some("a/b"), "s1"), "a/b");
        assert_eq!(agent_address(None, "s1"), "s1");
        assert_eq!(parent_agent_path("a/b"), "a");
        assert_eq!(parent_agent_path("a"), "");
    }

    #[test]
    fn reservations_reject_invalid_and_duplicate_names() {
        let mut reservations = SiblingNameReservations::new();
        let mut committed = BTreeSet::new();
        committed.insert("a".to_owned());
        assert_eq!(
            reservations
                .reserve("p", &committed, None)
                .expect("auto name"),
            "agent-1"
        );
        assert_eq!(
            reservations
                .reserve("p", &committed, None)
                .expect("next free"),
            "agent-2"
        );
        let duplicate = reservations
            .reserve("p", &committed, Some("a"))
            .expect_err("duplicate");
        assert_eq!(duplicate.code, SubagentErrorCode::DuplicateAgentName);
        assert_eq!(
            duplicate.message,
            "agent name \"a\" is already used by another subagent you created; choose another name"
        );
        let invalid = reservations
            .reserve("p", &committed, Some("lead"))
            .expect_err("invalid");
        assert_eq!(invalid.code, SubagentErrorCode::InvalidAgentName);
        assert_eq!(
            invalid.message,
            "agent name \"lead\" is invalid; use 1-32 lower-case letters, digits, or hyphens starting with a letter, other than \"lead\""
        );
        reservations.release("p", "agent-1");
        assert_eq!(
            reservations
                .reserve("p", &committed, None)
                .expect("released"),
            "agent-1"
        );
    }
}
