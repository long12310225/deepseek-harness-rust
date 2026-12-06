//! The `permissionPresets` Remote namespace.
//!
//! Ports `packages/interaction/permission-presets`: the process catalog of
//! configured presets and the `set` switch that appends `permission/preset`
//! plus the sandbox/approval knob events (D-138).

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;

/// The `permissionPresets` methods this host implements.
pub const PERMISSION_PRESETS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "permissionPresets/catalog",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "permissionPresets/set",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

/// One configured permission preset.
pub struct Preset {
    name: &'static str,
    sandbox: &'static str,
    approval: &'static str,
    description: &'static str,
}

/// The base-bundle preset table.
pub const PRESETS: &[Preset] = &[
    Preset {
        name: "read-only",
        sandbox: "read-only",
        approval: "ask",
        description: "Read-only access; writes and commands require approval.",
    },
    Preset {
        name: "workspace-write",
        sandbox: "workspace-write",
        approval: "ask",
        description: "Write inside the workspace and permitted temporary directories; wider retries require approval.",
    },
    Preset {
        name: "danger-full-access",
        sandbox: "danger-full-access",
        approval: "never",
        description: "Full file access without approval prompts.",
    },
];

/// The configured default preset.
pub const DEFAULT_PRESET: &str = "workspace-write";

/// The `permissionPresets` namespace.
#[derive(Clone, Debug, Default)]
pub struct PermissionPresetsApi;

fn option(preset: &Preset) -> Value {
    json!({
        "value": preset.name,
        "name": preset.name,
        "description": preset.description,
    })
}

impl PermissionPresetsApi {
    /// Dispatch one `permissionPresets` endpoint.
    ///
    /// # Errors
    ///
    /// A malformed request, an unknown preset, or a Session write failure.
    pub fn call(
        &self,
        sessions: &dyn SessionSource,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        match endpoint {
            "permissionPresets/catalog" => {
                let options: Vec<Value> = PRESETS.iter().map(option).collect();
                Ok(json!({
                    "options": options,
                    "defaultOptions": options.clone(),
                    "defaultPreset": DEFAULT_PRESET,
                }))
            }
            "permissionPresets/set" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "args field \"request\" must be a plain object",
                        )
                    })?;
                let session_id = request
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request field \"sessionId\" must be a string",
                        )
                    })?;
                let _ = sessions.artifact(session_id).map_err(|_| {
                    RpcFailure::new(
                        "gateway/bad-request",
                        format!("session \"{session_id}\" is not live"),
                        json!({ "sessionId": session_id }),
                    )
                })?;
                let name = request
                    .get("preset")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request field \"preset\" must be a string",
                        )
                    })?;
                let Some(preset) = PRESETS.iter().find(|preset| preset.name == name) else {
                    return Err(RpcFailure::new(
                        "gateway/bad-request",
                        format!("unknown permission preset {name:?}"),
                        json!({ "preset": name }),
                    ));
                };
                sessions
                    .append_event(
                        session_id,
                        "permission/preset",
                        json!({ "preset": preset.name }),
                    )
                    .map_err(RpcFailure::from)?;
                sessions
                    .append_event(
                        session_id,
                        "sandbox/mode",
                        json!({ "mode": preset.sandbox }),
                    )
                    .map_err(RpcFailure::from)?;
                sessions
                    .append_event(
                        session_id,
                        "approval/policy",
                        json!({ "policy": preset.approval }),
                    )
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "currentValue": preset.name }))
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
    fn catalog_lists_the_configured_presets() {
        let value = PermissionPresetsApi
            .call(&sessions(), "permissionPresets/catalog", &Map::new())
            .expect("catalog");
        let values: Vec<&str> = value["options"]
            .as_array()
            .expect("options")
            .iter()
            .filter_map(|option| option["value"].as_str())
            .collect();
        assert_eq!(
            values,
            vec!["read-only", "workspace-write", "danger-full-access"]
        );
        assert_eq!(value["defaultPreset"], "workspace-write");
        assert_eq!(value["defaultOptions"], value["options"]);
    }

    #[test]
    fn set_appends_the_preset_and_knobs() {
        let sessions = sessions();
        let value = PermissionPresetsApi
            .call(
                &sessions,
                "permissionPresets/set",
                &args(json!({ "request": { "sessionId": "s-1", "preset": "read-only" } })),
            )
            .expect("set");
        assert_eq!(value["currentValue"], "read-only");
        let artifact = sessions.artifact("s-1").expect("artifact");
        let types: Vec<&str> = artifact
            .events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            types,
            vec!["permission/preset", "sandbox/mode", "approval/policy"]
        );
        assert_eq!(artifact.events[1].data["mode"], "read-only");
        assert_eq!(artifact.events[2].data["policy"], "ask");
    }

    #[test]
    fn set_refuses_unknown_presets_and_sessions() {
        let sessions = sessions();
        let unknown = PermissionPresetsApi
            .call(
                &sessions,
                "permissionPresets/set",
                &args(json!({ "request": { "sessionId": "s-1", "preset": "nope" } })),
            )
            .expect_err("unknown preset");
        assert_eq!(unknown.code, "gateway/bad-request");
        let missing = PermissionPresetsApi
            .call(
                &sessions,
                "permissionPresets/set",
                &args(json!({ "request": { "sessionId": "missing", "preset": "read-only" } })),
            )
            .expect_err("missing session");
        assert_eq!(missing.code, "gateway/bad-request");
    }
}
