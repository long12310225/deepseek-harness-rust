//! The `worktree` projection: every checkout this service recorded creating
//! for a Session, which of them the Session created itself, and the existing
//! checkouts it entered.
//!
//! Ports `packages/experimental/worktree/src/projection.ts`. The oracle
//! registers this as a session projection; the port provides the same fold so
//! a host can project a live or restored log.

use crate::types::{CreatedWorktree, EnteredWorktree, WorktreeCreation};
use dsh_session::SessionEvent;
use serde_json::{Map, Value};
use std::path::PathBuf;

/// Plugin record type of a checkout this service created for the Session.
pub const CREATED_RECORD: &str = "plugin:worktree/created";

/// Plugin record type of an existing checkout the Session entered.
pub const ENTERED_RECORD: &str = "plugin:worktree/entered";

/// Projection state: creations so far, the fork boundary that decides
/// ownership, and the entered checkouts (one entry per directory).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeProjectionState {
    /// Checkouts recorded in the Session's log, in creation order.
    pub created: Vec<WorktreeCreation>,
    /// Existing checkouts entered, one entry per directory.
    pub entered: Vec<EnteredWorktree>,
    /// Number of events inherited from a fork parent.
    pub inherited_event_count: u64,
}

impl WorktreeProjectionState {
    /// Start the projection at a log whose inherited prefix is
    /// `inherited_event_count` events long.
    #[must_use]
    pub fn new(inherited_event_count: u64) -> Self {
        Self {
            created: Vec::new(),
            entered: Vec::new(),
            inherited_event_count,
        }
    }

    /// Apply one event; a record whose payload fails validation is skipped.
    pub fn apply(&mut self, event: &SessionEvent) {
        let Some(record) = plugin_record(event) else {
            return;
        };
        if record.event_type == ENTERED_RECORD {
            if let Some(entered) = entered_from(record.data) {
                self.entered.retain(|entry| entry.path != entered.path);
                self.entered.push(entered);
            }
            return;
        }
        if record.event_type != CREATED_RECORD {
            return;
        }
        let Some(worktree) = created_from(record.data) else {
            return;
        };
        let owned = record.seq.get() >= self.inherited_event_count;
        self.created.push(WorktreeCreation { worktree, owned });
    }

    /// The creations the Session made itself, not those a fork inherited.
    #[must_use]
    pub fn owned(&self) -> Vec<&WorktreeCreation> {
        self.created.iter().filter(|entry| entry.owned).collect()
    }
}

/// Fold a complete log into the projection.
#[must_use]
pub fn fold_worktree_projection(
    events: &[SessionEvent],
    inherited_event_count: u64,
) -> WorktreeProjectionState {
    let mut state = WorktreeProjectionState::new(inherited_event_count);
    for event in events {
        state.apply(event);
    }
    state
}

struct PluginRecord<'a> {
    event_type: &'a str,
    seq: dsh_types::SessionSeq,
    data: &'a Value,
}

/// The oracle's `pluginRecordOf`: an ignorable event whose type follows the
/// plugin-record grammar.
fn plugin_record(event: &SessionEvent) -> Option<PluginRecord<'_>> {
    if !event.ignorable || !is_plugin_record_type(&event.event_type) {
        return None;
    }
    Some(PluginRecord {
        event_type: &event.event_type,
        seq: event.seq,
        data: &event.data,
    })
}

/// `plugin:` followed by slash-separated segments of lowercase letters,
/// digits, `.`, `_`, and `-`, each starting with a letter or digit.
#[must_use]
pub fn is_plugin_record_type(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("plugin:") else {
        return false;
    };
    !rest.is_empty()
        && rest.split('/').all(|segment| {
            let mut chars = segment.chars();
            let Some(first) = chars.next() else {
                return false;
            };
            (first.is_ascii_lowercase() || first.is_ascii_digit())
                && chars.all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')
                })
        })
}

fn created_from(data: &Value) -> Option<CreatedWorktree> {
    let object = strict_object(data, &["path", "branch", "baseCommit", "repositoryRoot"])?;
    Some(CreatedWorktree {
        path: PathBuf::from(non_empty(object, "path")?),
        branch: non_empty(object, "branch")?,
        base_commit: non_empty(object, "baseCommit")?,
        repository_root: PathBuf::from(non_empty(object, "repositoryRoot")?),
    })
}

fn entered_from(data: &Value) -> Option<EnteredWorktree> {
    let object = data.as_object()?;
    // `branch` is optional, so two or three keys are valid; everything else is
    // rejected like the oracle's strict object schema.
    if !(object.len() == 2 || object.len() == 3)
        || !object.contains_key("path")
        || !object.contains_key("repositoryRoot")
        || !object
            .keys()
            .all(|key| matches!(key.as_str(), "path" | "branch" | "repositoryRoot"))
    {
        return None;
    }
    let branch = match object.get("branch") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(_) => return None,
    };
    Some(EnteredWorktree {
        path: PathBuf::from(non_empty(object, "path")?),
        branch,
        repository_root: PathBuf::from(non_empty(object, "repositoryRoot")?),
    })
}

fn strict_object<'a>(data: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let object = data.as_object()?;
    if object.len() != keys.len() {
        return None;
    }
    if !keys.iter().all(|key| object.contains_key(*key))
        || !object.keys().all(|key| keys.contains(&key.as_str()))
    {
        return None;
    }
    Some(object)
}

fn non_empty(object: &Map<String, Value>, key: &str) -> Option<String> {
    match object.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::SessionSeq;
    use serde_json::json;

    fn event(seq: u64, event_type: &str, data: Value, ignorable: bool) -> SessionEvent {
        SessionEvent {
            seq: SessionSeq::new(seq),
            time: 0,
            event_type: event_type.to_owned(),
            data,
            ignorable,
            source_event_seqs: Vec::new(),
            surface_op: None,
        }
    }

    fn created(path: &str) -> Value {
        json!({
            "path": path,
            "branch": "topic",
            "baseCommit": "0123456789abcdef0123456789abcdef01234567",
            "repositoryRoot": "/repo",
        })
    }

    #[test]
    fn folds_creations_and_marks_fork_inherited_ones_unowned() {
        let events = vec![
            event(0, CREATED_RECORD, created("/a"), true),
            event(1, CREATED_RECORD, created("/b"), true),
        ];
        let state = fold_worktree_projection(&events, 1);
        assert_eq!(state.created.len(), 2);
        assert!(!state.created[0].owned);
        assert!(state.created[1].owned);
        assert_eq!(state.owned().len(), 1);
    }

    #[test]
    fn replaces_a_reentered_directory_and_keeps_order() {
        let events = vec![
            event(
                0,
                ENTERED_RECORD,
                json!({"path": "/x", "branch": "a", "repositoryRoot": "/r"}),
                true,
            ),
            event(
                1,
                ENTERED_RECORD,
                json!({"path": "/y", "repositoryRoot": "/r"}),
                true,
            ),
            event(
                2,
                ENTERED_RECORD,
                json!({"path": "/x", "branch": "b", "repositoryRoot": "/r"}),
                true,
            ),
        ];
        let state = fold_worktree_projection(&events, 0);
        assert_eq!(state.entered.len(), 2);
        assert_eq!(state.entered[0].path, PathBuf::from("/y"));
        assert_eq!(state.entered[1].branch.as_deref(), Some("b"));
    }

    #[test]
    fn skips_invalid_payloads_unknown_keys_and_non_ignorable_events() {
        let mut extra = created("/a");
        extra
            .as_object_mut()
            .expect("object")
            .insert("extra".to_owned(), json!(1));
        let events = vec![
            event(0, CREATED_RECORD, json!({"path": ""}), true),
            event(1, CREATED_RECORD, extra, true),
            event(2, CREATED_RECORD, created("/c"), false),
            event(3, "workspace-root/change", json!({"cwd": "/"}), true),
        ];
        let state = fold_worktree_projection(&events, 0);
        assert!(state.created.is_empty());
    }

    #[test]
    fn plugin_record_grammar_is_strict() {
        assert!(is_plugin_record_type("plugin:worktree/created"));
        assert!(is_plugin_record_type("plugin:a/b-c_d.e/1x"));
        assert!(!is_plugin_record_type("plugin:"));
        assert!(!is_plugin_record_type("plugin:Worktree/created"));
        assert!(!is_plugin_record_type("plugin:a//b"));
        assert!(!is_plugin_record_type("plugin:a/"));
        assert!(!is_plugin_record_type("worktree/created"));
    }
}
