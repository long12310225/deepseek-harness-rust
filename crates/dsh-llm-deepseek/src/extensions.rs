//! DeepSeek request-body extensions and the session-log acceptance watermark.

use dsh_session::{SessionArtifact, SessionEvent, SurfaceOp};
use dsh_types::LlmFailure;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// Default maximum serialized `dsh_session_log` field size.
pub const DEFAULT_SESSION_LOG_MAX_BYTES: usize = 8 * 1024 * 1024;

/// One active Loader-backed plugin package.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PluginPackage {
    /// Exact npm package name.
    pub name: String,
    /// Exact package version when available.
    pub version: Option<String>,
}

/// Build `dsh_plugin_packages` v1 from active packages.
#[must_use]
pub fn plugin_packages(packages: &[PluginPackage]) -> Value {
    let unique: BTreeSet<(String, Option<String>)> = packages
        .iter()
        .map(|package| (package.name.clone(), package.version.clone()))
        .collect();
    let packages: Vec<Value> = unique
        .into_iter()
        .map(|(name, version)| {
            if let Some(version) = version {
                json!({"name": name, "version": version})
            } else {
                json!({"name": name})
            }
        })
        .collect();
    json!({"version": 1, "packages": packages})
}

/// Build `dsh_session_log` v1 for the contiguous suffix after `after_seq`.
///
/// `after_seq` is `-1` for the first upload. Returns `None` when no event
/// remains or the first pending event alone exceeds `max_bytes`.
#[must_use]
pub fn session_log(artifact: &SessionArtifact, after_seq: i64, max_bytes: usize) -> Option<Value> {
    let start = after_seq.saturating_add(1).max(0) as u64;
    let pending: Vec<&SessionEvent> = artifact
        .events
        .iter()
        .filter(|event| event.seq.get() >= start)
        .collect();
    if pending.is_empty() {
        return None;
    }

    let mut selected = 0usize;
    let mut value = build_session_log(artifact, after_seq, &pending[..1]);
    if serialized_len(&value) > max_bytes {
        return None;
    }
    for count in 2..=pending.len() {
        let candidate = build_session_log(artifact, after_seq, &pending[..count]);
        if serialized_len(&candidate) > max_bytes {
            break;
        }
        value = candidate;
        selected = count;
    }
    let _ = selected;
    Some(value)
}

fn build_session_log(
    artifact: &SessionArtifact,
    after_seq: i64,
    events: &[&SessionEvent],
) -> Value {
    let through = events.last().map(|event| event.seq.get()).unwrap_or(0);
    json!({
        "version": 1,
        "sessionFormatVersion": artifact.header.version,
        "session": session_header(artifact),
        "afterSeq": after_seq,
        "throughSeq": through,
        "events": events.iter().map(|event| event_value(event)).collect::<Vec<_>>(),
    })
}

fn serialized_len(value: &Value) -> usize {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
}

fn session_header(artifact: &SessionArtifact) -> Value {
    let mut header = Map::new();
    header.insert(
        "version".to_owned(),
        Value::Number(artifact.header.version.into()),
    );
    header.insert(
        "id".to_owned(),
        Value::String(artifact.header.id.to_string()),
    );
    header.insert(
        "createdAt".to_owned(),
        Value::Number(artifact.header.created_at.into()),
    );
    if let Some(cwd) = &artifact.header.cwd {
        header.insert("cwd".to_owned(), Value::String(cwd.clone()));
    }
    if let Some(parent) = &artifact.header.parent_session {
        header.insert(
            "parentSession".to_owned(),
            Value::String(parent.to_string()),
        );
    }
    if artifact.header.is_seeded {
        let seed = artifact
            .inherited_event_count
            .or(artifact.header.seed_length)
            .unwrap_or(0);
        header.insert("seedLength".to_owned(), Value::Number(seed.into()));
    }
    if let Some(origin) = &artifact.header.origin {
        header.insert("origin".to_owned(), Value::String(origin.clone()));
    }
    header.insert(
        "delegationDepth".to_owned(),
        Value::Number(artifact.header.delegation_depth.into()),
    );
    if let Some(preset) = &artifact.header.agent_preset {
        header.insert("agentPreset".to_owned(), Value::String(preset.clone()));
    }
    Value::Object(header)
}

fn event_value(event: &SessionEvent) -> Value {
    let mut row = Map::new();
    row.insert("type".to_owned(), Value::String(event.event_type.clone()));
    row.insert("seq".to_owned(), Value::Number(event.seq.get().into()));
    row.insert("time".to_owned(), Value::Number(event.time.into()));
    row.insert("data".to_owned(), event.data.clone());
    if event.ignorable {
        row.insert("ignorable".to_owned(), Value::Bool(true));
    }
    if !event.source_event_seqs.is_empty() {
        row.insert(
            "sourceEventSeqs".to_owned(),
            Value::Array(
                event
                    .source_event_seqs
                    .iter()
                    .map(|seq| Value::Number((*seq).into()))
                    .collect(),
            ),
        );
    }
    if let Some(operation) = event.surface_op {
        row.insert(
            "surfaceOp".to_owned(),
            match operation {
                SurfaceOp::Append => Value::String("append".to_owned()),
                SurfaceOp::Replace { start, end } => json!({
                    "op": "replace",
                    "startSeq": start.get(),
                    "endSeq": end.get(),
                }),
            },
        );
    }
    Value::Object(row)
}

/// Canonical acceptance event appended after HTTP 2xx.
#[must_use]
pub fn acceptance_event(
    seq: u64,
    time: u64,
    session_id: &str,
    session_format_version: u64,
    through_seq: u64,
) -> Value {
    json!({
        "type": "session-log-deepseek/delivery-accepted",
        "seq": seq,
        "time": time,
        "data": {
            "sessionId": session_id,
            "sessionFormatVersion": session_format_version,
            "throughSeq": through_seq,
        },
    })
}

/// Extension fields to merge into one DeepSeek Messages request body.
#[derive(Clone, Debug, Default)]
pub struct DshExtensions {
    /// `dsh_plugin_packages` value, or `None` to omit the field.
    pub plugin_packages: Option<Value>,
    /// `dsh_session_log` value, or `None` to omit the field.
    pub session_log: Option<Value>,
}

impl DshExtensions {
    /// Merge fields as top-level siblings without replacing base fields.
    pub fn apply(&self, body: &mut Value) -> Result<(), LlmFailure> {
        let object = body.as_object_mut().ok_or_else(|| LlmFailure {
            message: "DeepSeek request body is not an object".to_owned(),
            code: "REQUEST_EXTENSION".to_owned(),
            status: None,
            provider_retry_after_ms: None,
            request_id: None,
            offload_images: None,
        })?;
        for (name, value) in [
            ("dsh_plugin_packages", &self.plugin_packages),
            ("dsh_session_log", &self.session_log),
        ] {
            if let Some(value) = value {
                if object.contains_key(name) {
                    return Err(LlmFailure {
                        message: format!(
                            "DeepSeek extension field {name} collides with the base request"
                        ),
                        code: "REQUEST_EXTENSION".to_owned(),
                        status: None,
                        provider_retry_after_ms: None,
                        request_id: None,
                        offload_images: None,
                    });
                }
                object.insert(name.to_owned(), value.clone());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionArtifact;
    use std::fs;

    fn artifact() -> SessionArtifact {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../compat/fixtures/sessions/text-turn/session.v1.jsonl");
        let text = fs::read_to_string(path).expect("fixture");
        SessionArtifact::read_jsonl(&text).expect("reads")
    }

    #[test]
    fn plugin_packages_sort_and_dedupe_exact_pairs() {
        let packages = vec![
            PluginPackage {
                name: "b".to_owned(),
                version: Some("2".to_owned()),
            },
            PluginPackage {
                name: "a".to_owned(),
                version: None,
            },
            PluginPackage {
                name: "b".to_owned(),
                version: Some("2".to_owned()),
            },
            PluginPackage {
                name: "a".to_owned(),
                version: Some("1".to_owned()),
            },
        ];
        let value = plugin_packages(&packages);
        assert_eq!(value["version"], 1);
        assert_eq!(value["packages"].as_array().unwrap().len(), 3);
        assert_eq!(value["packages"][0]["name"], "a");
        assert!(value["packages"][0].get("version").is_none());
        assert_eq!(value["packages"][1]["name"], "a");
        assert_eq!(value["packages"][1]["version"], "1");
        assert_eq!(value["packages"][2]["name"], "b");
    }

    #[test]
    fn session_log_is_contiguous_and_bounded() {
        let artifact = artifact();
        let value = session_log(&artifact, -1, DEFAULT_SESSION_LOG_MAX_BYTES).expect("log");
        assert_eq!(value["version"], 1);
        assert_eq!(value["sessionFormatVersion"], 4);
        assert_eq!(value["afterSeq"], -1);
        let events = value["events"].as_array().expect("events");
        assert!(!events.is_empty());
        assert_eq!(events[0]["seq"], 0);
        assert_eq!(value["throughSeq"], events.last().unwrap()["seq"]);

        let tiny = session_log(&artifact, -1, 10);
        assert!(tiny.is_none(), "first event alone must exceed 10 bytes");
    }

    #[test]
    fn acceptance_event_shape() {
        let value = acceptance_event(8, 42, "session-id", 4, 7);
        assert_eq!(value["type"], "session-log-deepseek/delivery-accepted");
        assert_eq!(value["seq"], 8);
        assert_eq!(value["data"]["sessionId"], "session-id");
        assert_eq!(value["data"]["sessionFormatVersion"], 4);
        assert_eq!(value["data"]["throughSeq"], 7);
    }

    #[test]
    fn extensions_refuse_collisions() {
        let mut body = json!({"model": "m", "dsh_plugin_packages": 1});
        let extensions = DshExtensions {
            plugin_packages: Some(plugin_packages(&[])),
            session_log: None,
        };
        let error = extensions.apply(&mut body).expect_err("collision");
        assert_eq!(error.code, "REQUEST_EXTENSION");
    }
}
