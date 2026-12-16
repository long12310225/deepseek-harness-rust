//! The `agentPresets` Remote namespace.
//!
//! Ports the shipped roster of `packages/preset/agent-preset-registry`:
//! `list` returns the four web-bundle presets with the `standard` default,
//! `read` returns the declared child-plugin YAML, and `select` records a
//! Session's preset before its first turn (D-139).

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;

/// The `agentPresets` methods this host implements.
pub const AGENT_PRESETS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "agentPresets/list",
        parameters: &["agentPreset"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "agentPresets/read",
        parameters: &["agentPreset"],
        required: &["agentPreset"],
        stream: false,
    },
    MethodSpec {
        endpoint: "agentPresets/select",
        parameters: &["agentId", "agentPreset"],
        required: &["agentId", "agentPreset"],
        stream: false,
    },
    MethodSpec {
        endpoint: "agentPresets/composed",
        parameters: &["agentId"],
        required: &["agentId"],
        stream: false,
    },
];

/// One shipped preset.
pub struct ShippedPreset {
    id: &'static str,
    order: u64,
}

/// The web-bundle preset roster.
pub const SHIPPED_PRESETS: &[ShippedPreset] = &[
    ShippedPreset {
        id: "standard",
        order: 1,
    },
    ShippedPreset {
        id: "chat",
        order: 2,
    },
    ShippedPreset {
        id: "ptc",
        order: 3,
    },
    ShippedPreset {
        id: "minimal",
        order: 4,
    },
    ShippedPreset {
        id: "cordis",
        order: 5,
    },
];

/// The composition default for a new Session.
pub const DEFAULT_AGENT_PRESET: &str = "standard";

fn preset_ids() -> Vec<&'static str> {
    SHIPPED_PRESETS.iter().map(|preset| preset.id).collect()
}

/// The effective preset identity, commitment state, and turn boundary of one
/// Session log.
///
/// Commitment mirrors the oracle's `agentPresetSelectable` projection:
/// unrecorded logs stay selectable across turns, a selected preset is recorded,
/// and the first `turn/start` under that recorded preset starts it for good.
pub(crate) fn agent_preset_state(
    artifact: &dsh_session::SessionArtifact,
) -> (Option<String>, &'static str, bool) {
    let mut preset = artifact.header.agent_preset.clone();
    let mut commitment = if preset.is_some() {
        "recorded"
    } else {
        "unrecorded"
    };
    let mut open_turn = false;
    for event in &artifact.events {
        match event.event_type.as_str() {
            "agent-preset/selected" => {
                if commitment != "started" {
                    commitment = "recorded";
                    if let Some(selected) = event.data.get("agentPreset").and_then(Value::as_str) {
                        preset = Some(selected.to_owned());
                    }
                }
            }
            "turn/start" => {
                open_turn = true;
                if commitment == "recorded" {
                    commitment = "started";
                }
            }
            "turn/end" => open_turn = false,
            _ => {}
        }
    }
    (preset, commitment, open_turn)
}

/// Extract the `plugins:` entry-list block from a preset patch file.
#[must_use]
pub fn plugins_block(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim_start().starts_with("plugins:") && line.starts_with(' '))?;
    let indent = lines[start].len() - lines[start].trim_start().len();
    let mut block = Vec::new();
    for line in &lines[start + 1..] {
        if line.trim().is_empty() {
            block.push(String::new());
            continue;
        }
        let line_indent = line.len() - line.trim_start().len();
        if line_indent <= indent {
            break;
        }
        block.push((*line).to_owned());
    }
    while block.last().is_some_and(|line| line.is_empty()) {
        block.pop();
    }
    Some(block.join("\n"))
}

/// The `agentPresets` namespace over the shipped roster.
#[derive(Clone, Debug, Default)]
pub struct AgentPresetsApi;

impl AgentPresetsApi {
    /// Dispatch one `agentPresets` endpoint.
    ///
    /// # Errors
    ///
    /// A malformed request, an unknown preset, or a locked Session.
    pub fn call(
        &self,
        sessions: &dyn SessionSource,
        preset_dir: Option<&std::path::Path>,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        match endpoint {
            "agentPresets/list" => {
                let presets: Vec<Value> = SHIPPED_PRESETS
                    .iter()
                    .map(|preset| {
                        json!({
                            "id": preset.id,
                            "order": preset.order,
                            "isDefault": preset.id == DEFAULT_AGENT_PRESET,
                        })
                    })
                    .collect();
                Ok(json!({ "presets": presets }))
            }
            "agentPresets/read" => {
                let agent_preset =
                    args.get("agentPreset")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            RpcFailure::gateway(
                                "gateway/arguments-invalid",
                                endpoint,
                                "args field \"agentPreset\" must be a string",
                            )
                        })?;
                if !preset_ids().contains(&agent_preset) {
                    return Err(RpcFailure::new(
                        "agent-preset/not-found",
                        format!("Unknown agent preset: {agent_preset}"),
                        json!({ "agentPreset": agent_preset, "available": preset_ids() }),
                    ));
                }
                let content = preset_dir
                    .map(|dir| dir.join(format!("{agent_preset}.patch.yml")))
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .and_then(|text| plugins_block(&text))
                    .unwrap_or_default();
                Ok(json!({ "agentPreset": agent_preset, "content": content }))
            }
            "agentPresets/select" => {
                let session_id = args
                    .get("agentId")
                    .and_then(Value::as_str)
                    .or_else(|| args.get("sessionId").and_then(Value::as_str))
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "args field \"agentId\" must be a string",
                        )
                    })?;
                let agent_preset =
                    args.get("agentPreset")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            RpcFailure::gateway(
                                "gateway/arguments-invalid",
                                endpoint,
                                "args field \"agentPreset\" must be a string",
                            )
                        })?;
                if !preset_ids().contains(&agent_preset) {
                    return Err(RpcFailure::new(
                        "agent-preset/not-found",
                        format!("Unknown agent preset: {agent_preset}"),
                        json!({ "agentPreset": agent_preset, "available": preset_ids() }),
                    ));
                }
                let artifact = sessions.artifact(session_id).map_err(|_| {
                    RpcFailure::new(
                        "gateway/bad-request",
                        format!("session \"{session_id}\" is not live"),
                        json!({ "sessionId": session_id }),
                    )
                })?;
                let (current, commitment, open_turn) = agent_preset_state(&artifact);
                if open_turn || commitment == "started" {
                    return Err(RpcFailure::new(
                        "agent-preset/locked",
                        "This session has already started",
                        json!({ "sessionId": session_id, "agentPreset": agent_preset }),
                    ));
                }
                if commitment == "recorded" && current.as_deref() == Some(agent_preset) {
                    return Ok(Value::String(agent_preset.to_owned()));
                }
                sessions
                    .append_event(
                        session_id,
                        "agent-preset/selected",
                        json!({ "agentPreset": agent_preset }),
                    )
                    .map_err(RpcFailure::from)?;
                Ok(Value::String(agent_preset.to_owned()))
            }
            "agentPresets/composed" => {
                let session_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
                    RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        endpoint,
                        "args field \"agentId\" must be a string",
                    )
                })?;
                let artifact = sessions.artifact(session_id).map_err(|_| {
                    RpcFailure::new(
                        "gateway/bad-request",
                        format!("session \"{session_id}\" is not live"),
                        json!({ "sessionId": session_id }),
                    )
                })?;
                let (preset, _, _) = agent_preset_state(&artifact);
                Ok(preset.map_or(Value::Null, Value::String))
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::MemorySessions;
    use dsh_session::{SessionArtifact, SessionHeader};
    use dsh_types::SessionId;

    fn sessions() -> MemorySessions {
        let sessions = MemorySessions::new();
        let header = SessionHeader::new(SessionId::new("s-1"), 1);
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        sessions
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn lists_and_reads_the_shipped_roster() {
        let api = AgentPresetsApi;
        let list = api
            .call(&sessions(), None, "agentPresets/list", &Map::new())
            .expect("list");
        assert_eq!(list["presets"][0]["id"], "standard");
        assert_eq!(list["presets"][0]["isDefault"], true);
        assert_eq!(list["presets"][1]["id"], "chat");
        assert_eq!(list["presets"][2]["id"], "ptc");
        assert_eq!(list["presets"][4]["id"], "cordis");
        let read = api
            .call(
                &sessions(),
                None,
                "agentPresets/read",
                &args(json!({ "agentPreset": "standard" })),
            )
            .expect("read");
        assert_eq!(read["agentPreset"], "standard");
        let missing = api
            .call(
                &sessions(),
                None,
                "agentPresets/read",
                &args(json!({ "agentPreset": "nope" })),
            )
            .expect_err("unknown");
        assert_eq!(missing.code, "agent-preset/not-found");
    }

    #[test]
    fn selects_before_the_first_turn_and_locks_after() {
        let sessions = sessions();
        let api = AgentPresetsApi;
        let selected = api
            .call(
                &sessions,
                None,
                "agentPresets/select",
                &args(json!({ "agentId": "s-1", "agentPreset": "minimal" })),
            )
            .expect("select");
        assert_eq!(selected, "minimal");
        let artifact = sessions.artifact("s-1").expect("artifact");
        assert_eq!(artifact.events[0].event_type, "agent-preset/selected");
        assert_eq!(artifact.events[0].data["agentPreset"], "minimal");

        sessions
            .append_event("s-1", "turn/start", json!({ "turn": 1 }))
            .expect("turn start");
        sessions
            .append_event("s-1", "turn/end", json!({ "turn": 1 }))
            .expect("turn end");
        let locked = api
            .call(
                &sessions,
                None,
                "agentPresets/select",
                &args(json!({ "agentId": "s-1", "agentPreset": "standard" })),
            )
            .expect_err("locked");
        assert_eq!(locked.code, "agent-preset/locked");
    }

    #[test]
    fn an_unrecorded_log_stays_selectable_after_turns() {
        let sessions = MemorySessions::new();
        let header = SessionHeader::new(SessionId::new("s-2"), 1);
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        sessions
            .append_event("s-2", "turn/start", json!({ "turn": 1 }))
            .expect("turn start");
        sessions
            .append_event("s-2", "turn/end", json!({ "turn": 1 }))
            .expect("turn end");
        let selected = AgentPresetsApi
            .call(
                &sessions,
                None,
                "agentPresets/select",
                &args(json!({ "agentId": "s-2", "agentPreset": "chat" })),
            )
            .expect("selectable");
        assert_eq!(selected, "chat");
    }

    #[test]
    fn extracts_the_plugins_block() {
        let text = "x:\n  plugins:\n    - id: persona\n      name: p\n    - id: fs\n";
        assert_eq!(
            plugins_block(text).as_deref(),
            Some("    - id: persona\n      name: p\n    - id: fs")
        );
        assert_eq!(plugins_block("no plugins here"), None);
    }
}
