//! The durable subagent-child descriptor: the versioned, model-hidden
//! `subagent/descriptor` session event that identifies every session-backed
//! subagent.
//!
//! The manager appends each continuable child's descriptor during unpublished
//! setup, before its first request. Current records contain identity fields;
//! model choices belong to the child's own `model/selection` events. The
//! descriptor deliberately snapshots explicit fields rather than a
//! merge-extensible options object, so an unrelated extension value cannot make
//! continuation fail merely because it is not JSON.

use dsh_session::SessionEvent;
use serde_json::{Map, Value, json};

/// The current descriptor format version.
pub const SUBAGENT_DESCRIPTOR_VERSION: u64 = 3;

/// Whether the child is a terminal one-shot run or a resumable conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubagentDescriptorMode {
    /// A terminal run that cannot be cold-resumed.
    OneShot,
    /// A resumable conversation.
    Continuable,
}

impl SubagentDescriptorMode {
    /// Stable wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OneShot => "one-shot",
            Self::Continuable => "continuable",
        }
    }
}

/// The supported durable subagent identity record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentDescriptor {
    /// Descriptor format version.
    pub version: u64,
    /// Execution mode.
    pub mode: SubagentDescriptorMode,
    /// The provider that established the child.
    pub provider: String,
    /// The initial delegation's short description, kept for durable enumeration.
    pub label: Option<String>,
}

/// Build the current continuable child identity record.
#[must_use]
pub fn snapshot_subagent_descriptor(provider: &str, label: &str) -> SubagentDescriptor {
    SubagentDescriptor {
        version: SUBAGENT_DESCRIPTOR_VERSION,
        mode: SubagentDescriptorMode::Continuable,
        provider: provider.to_owned(),
        label: Some(label.to_owned()),
    }
}

/// The session event payload one continuable descriptor appends.
#[must_use]
pub fn descriptor_payload(descriptor: &SubagentDescriptor) -> Value {
    let mut payload = Map::new();
    payload.insert("version".to_owned(), json!(descriptor.version));
    payload.insert("mode".to_owned(), json!(descriptor.mode.as_str()));
    payload.insert("provider".to_owned(), json!(descriptor.provider));
    if let Some(label) = &descriptor.label {
        payload.insert("label".to_owned(), json!(label));
    }
    Value::Object(payload)
}

/// Fold a persisted child log to its supported descriptor.
///
/// The first `subagent/descriptor` event is authoritative: the establishing
/// provider appends exactly one, so a later same-type event cannot rewrite the
/// declared composition. A missing event, or an event written by a newer
/// format version, yields `None` (the child cannot be classified by this
/// runtime). A current-version payload outside its declared schema is an error.
pub fn fold_subagent_descriptor(
    events: &[SessionEvent],
) -> Result<Option<SubagentDescriptor>, String> {
    let Some(event) = events
        .iter()
        .find(|candidate| candidate.event_type == "subagent/descriptor")
    else {
        return Ok(None);
    };
    parse_subagent_descriptor(&event.data)
}

fn optional_string(value: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match value.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!(
            "persisted subagent descriptor {key} must be a string"
        )),
    }
}

fn assert_known_keys(value: &Map<String, Value>, keys: &[&str], path: &str) -> Result<(), String> {
    if let Some(unknown) = value.keys().find(|key| !keys.contains(&key.as_str())) {
        return Err(format!(
            "persisted subagent descriptor {path} has unknown field {unknown:?}"
        ));
    }
    Ok(())
}

fn parse_subagent_descriptor(value: &Value) -> Result<Option<SubagentDescriptor>, String> {
    let Some(object) = value.as_object() else {
        return Err("persisted subagent descriptor payload must be an object".to_owned());
    };
    let Some(version) = object.get("version").and_then(Value::as_u64) else {
        return Err("persisted subagent descriptor version must be a number".to_owned());
    };
    if version != SUBAGENT_DESCRIPTOR_VERSION {
        return Ok(None);
    }
    let mode = match object.get("mode").and_then(Value::as_str) {
        Some("one-shot") => SubagentDescriptorMode::OneShot,
        Some("continuable") => SubagentDescriptorMode::Continuable,
        _ => {
            return Err(
                "persisted subagent descriptor mode must be \"one-shot\" or \"continuable\""
                    .to_owned(),
            );
        }
    };
    match mode {
        SubagentDescriptorMode::OneShot => {
            assert_known_keys(object, &["version", "mode", "provider", "label"], "payload")?;
            let Some(provider) = object.get("provider").and_then(Value::as_str) else {
                return Err("persisted subagent descriptor provider must be a string".to_owned());
            };
            let label = optional_string(object, "label")?;
            Ok(Some(SubagentDescriptor {
                version,
                mode,
                provider: provider.to_owned(),
                label,
            }))
        }
        SubagentDescriptorMode::Continuable => {
            assert_known_keys(
                object,
                &[
                    "version",
                    "mode",
                    "provider",
                    "label",
                    "agentProvider",
                    "agentModel",
                    "agentReasoningEffort",
                    "persona",
                    "toolFilter",
                ],
                "payload",
            )?;
            let Some(provider) = object.get("provider").and_then(Value::as_str) else {
                return Err("persisted subagent descriptor provider must be a string".to_owned());
            };
            let Some(label) = object.get("label").and_then(Value::as_str) else {
                return Err("persisted subagent descriptor label must be a string".to_owned());
            };
            Ok(Some(SubagentDescriptor {
                version,
                mode,
                provider: provider.to_owned(),
                label: Some(label.to_owned()),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionEvent;
    use dsh_types::SessionSeq;

    fn descriptor_event(data: Value) -> SessionEvent {
        SessionEvent {
            seq: SessionSeq::new(0),
            time: 0,
            event_type: "subagent/descriptor".to_owned(),
            data,
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: None,
        }
    }

    #[test]
    fn snapshots_the_current_identity_record() {
        let descriptor = snapshot_subagent_descriptor("spawn", "do a thing");
        assert_eq!(
            descriptor_payload(&descriptor),
            json!({"version": 3, "mode": "continuable", "provider": "spawn", "label": "do a thing"})
        );
    }

    #[test]
    fn folds_the_first_current_descriptor() {
        let events = vec![
            descriptor_event(
                json!({"version": 3, "mode": "continuable", "provider": "fork", "label": "l"}),
            ),
            descriptor_event(json!({"version": 3, "mode": "one-shot", "provider": "other"})),
        ];
        let folded = fold_subagent_descriptor(&events)
            .expect("folds")
            .expect("descriptor");
        assert_eq!(folded.provider, "fork");
        assert_eq!(folded.label.as_deref(), Some("l"));
    }

    #[test]
    fn ignores_unknown_versions_and_rejects_malformed_payloads() {
        assert_eq!(
            fold_subagent_descriptor(&[descriptor_event(json!({"version": 2}))]).expect("ignored"),
            None
        );
        assert_eq!(fold_subagent_descriptor(&[]).expect("absent"), None);
        let malformed = fold_subagent_descriptor(&[descriptor_event(
            json!({"version": 3, "mode": "continuable"}),
        )])
        .expect_err("rejects");
        assert_eq!(
            malformed,
            "persisted subagent descriptor provider must be a string"
        );
        let unknown = fold_subagent_descriptor(&[descriptor_event(json!({
            "version": 3, "mode": "continuable", "provider": "spawn", "label": "l", "extra": 1
        }))])
        .expect_err("rejects unknown fields");
        assert!(unknown.contains("has unknown field"));
    }
}
