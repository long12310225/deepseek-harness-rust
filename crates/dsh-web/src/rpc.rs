//! The `/api/<namespace>/<method>` RPC contract the vendored client speaks.
//!
//! Ported from the oracle's Typert Gateway at the pinned commit, restricted to
//! the methods the web client needs to boot, list Sessions, open one with
//! history, follow live events, send a prompt, answer an approval, read
//! settings, and read health. Every shape below is pinned to the oracle:
//!
//! * HTTP request body `{"type":"client-request","rpcId":..,"method":..,"payload":{"args":{..}}}`.
//! * HTTP response body `{"type":"server-response","rpcId":<echo>,"result":{"ok":true,"value":..}}`
//!   or `{"...","result":{"ok":false,"error":{"code","message","details"}}}`.
//! * Stream frames over `/api/remote.mux` with `{"type":"open","streamId","endpoint","payload"}`.
//!
//! A method that declares one request object carries it as the `request` wire
//! field, which is the field name the oracle's generated descriptor binds
//! (`args: { request: { .. } }`); methods with positional parameters name each
//! one directly (`settings/update` binds `ns`, `patch`, `expectedRevision`).
//! Gateway failures carry the oracle's stable codes and its
//! `typert gateway: <endpoint>: <diagnostic>` message framing.

use crate::binary::BinaryAttachment;
use crate::credentials::CredentialsApi;
use crate::sessions::{
    PromptRequest, SessionFailure, SessionSource, artifact_seq, wire_header, wire_record,
};
use crate::settings_view::SettingsWrite;
use crate::workspace_bytes::{self, WorkspaceBytes};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Forwarded-event stream endpoint owned by the gateway.
pub const EVENT_STREAM_ENDPOINT: &str = "$events";

/// Unary endpoint carrying one forwarded-event outcome.
pub const EVENT_RESULT_ENDPOINT: &str = "$events/result";

/// Empty standard payload that opens the forwarded-event stream.
#[must_use]
pub fn empty_event_payload() -> Value {
    json!({ "args": {} })
}

/// One Remote call failure on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcFailure {
    /// Stable failure code.
    pub code: String,
    /// Human diagnostic carried across the wire.
    pub message: String,
    /// Structured payload typed by the code.
    pub details: Value,
}

impl RpcFailure {
    /// Build one failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }

    /// Wire form inside a `server-response` or a stream `error` frame.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        json!({
            "code": self.code,
            "message": self.message,
            "details": self.details,
        })
    }

    /// The gateway's own failure framing.
    #[must_use]
    pub fn gateway(code: &str, endpoint: &str, message: &str) -> Self {
        Self::new(
            code,
            format!("typert gateway: {endpoint}: {message}"),
            json!({ "endpoint": endpoint }),
        )
    }
}

impl From<SessionFailure> for RpcFailure {
    fn from(failure: SessionFailure) -> Self {
        Self::new(failure.code, failure.message, failure.details)
    }
}

/// Quote a value the way the oracle's `JSON.stringify` diagnostics do.
#[must_use]
pub fn quoted(value: &str) -> String {
    json!(value).to_string()
}

/// Split `namespace/method` into its two segments.
///
/// # Errors
///
/// Returns the oracle's `gateway/internal` failure when the endpoint is not
/// exactly two non-empty segments.
pub fn split_endpoint(endpoint: &str) -> Result<(&str, &str), RpcFailure> {
    let mut segments = endpoint.split('/');
    let namespace = segments.next().unwrap_or_default();
    let method = segments.next().unwrap_or_default();
    if namespace.is_empty() || method.is_empty() || segments.next().is_some() {
        return Err(RpcFailure::new(
            "gateway/internal",
            format!("invalid Remote endpoint {}", quoted(endpoint)),
            json!({}),
        ));
    }
    Ok((namespace, method))
}

/// Decode the `{ "args": { .. } }` payload every Remote call carries.
///
/// # Errors
///
/// Returns the oracle's `gateway/internal` failure when the payload is not a
/// plain object with exactly one plain-object `args` field.
pub fn decode_payload(payload: Option<&Value>) -> Result<Map<String, Value>, RpcFailure> {
    let Some(payload) = payload else {
        return Err(payload_failure());
    };
    let Some(object) = payload.as_object() else {
        return Err(payload_failure());
    };
    if object.len() != 1 || !object.get("args").is_some_and(Value::is_object) {
        return Err(payload_failure());
    }
    let args = object
        .get("args")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Ok(args)
}

fn payload_failure() -> RpcFailure {
    RpcFailure::new(
        "gateway/internal",
        "Remote payload must contain exactly one plain-object args field",
        json!({}),
    )
}

/// Which wire fields one method declares, and which it cannot dispatch without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodSpec {
    /// Stable `<namespace>/<method>` endpoint.
    pub endpoint: &'static str,
    /// Named wire fields the method's descriptor declares.
    pub parameters: &'static [&'static str],
    /// Fields the host cannot dispatch without; the rest may be omitted.
    pub required: &'static [&'static str],
    /// Whether the method is a stream (`@Remote({ mode: 'stream' })`).
    pub stream: bool,
}

/// The `session` namespace methods this host implements.
pub const SESSION_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "session/search",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/list",
        parameters: &["_request"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/events",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/page",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/follow",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "session/state",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/modelCatalog",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/observeState",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "session/observeEvent",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "session/control",
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: "session/prompt",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/cancel",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/attachment",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/updateQueue",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/fork",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/selectModel",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/initializeDefaultModel",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/observeProjections",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "session/projections",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/wait",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/create",
        parameters: &["request"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/rename",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

/// The `settings` namespace methods this host implements.
pub const SETTINGS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "settings/describe",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "settings/update",
        parameters: &["ns", "patch", "expectedRevision"],
        required: &["ns", "patch"],
        stream: false,
    },
    MethodSpec {
        endpoint: "settings/replace",
        parameters: &["ns", "section", "expectedRevision"],
        required: &["ns", "section"],
        stream: false,
    },
    MethodSpec {
        endpoint: "settings/mutate",
        parameters: &["ns", "ops", "expectedRevision"],
        required: &["ns", "ops"],
        stream: false,
    },
    MethodSpec {
        endpoint: "settings/openSettingsDocument",
        parameters: &[],
        required: &[],
        stream: false,
    },
];

/// The `credentials` namespace methods this host implements.
pub const CREDENTIAL_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "credentials/describe",
        parameters: &["refs"],
        required: &["refs"],
        stream: false,
    },
    MethodSpec {
        endpoint: "credentials/set",
        parameters: &["ref", "value"],
        required: &["ref", "value"],
        stream: false,
    },
    MethodSpec {
        endpoint: "credentials/unset",
        parameters: &["ref"],
        required: &["ref"],
        stream: false,
    },
];

/// The `models` namespace methods this host implements.
pub const MODEL_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "models/catalog",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "models/initializeDefaultModel",
        parameters: &[],
        required: &[],
        stream: false,
    },
];

/// The `workspaceFiles` namespace methods this host implements.
pub const WORKSPACE_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: workspace_bytes::READ_BYTES_ENDPOINT,
    parameters: &["workspaceFileScopeId", "path", "options"],
    required: &["workspaceFileScopeId", "path"],
    stream: false,
}];

/// The gateway-owned endpoints: the forwarded-event stream and its result RPC.
pub const GATEWAY_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: EVENT_STREAM_ENDPOINT,
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: EVENT_RESULT_ENDPOINT,
        parameters: &["clientId", "eventId", "outcome"],
        required: &["clientId", "eventId", "outcome"],
        stream: false,
    },
];

/// Every method descriptor this host can serve, in registry order.
pub fn method_specs() -> impl Iterator<Item = &'static MethodSpec> {
    SESSION_METHODS
        .iter()
        .chain(SETTINGS_METHODS)
        .chain(CREDENTIAL_METHODS)
        .chain(crate::market::MARKET_METHODS)
        .chain(crate::plugin_manager::PLUGIN_MANAGER_METHODS)
        .chain(crate::plugin_inventory::PLUGIN_INVENTORY_METHODS)
        .chain(crate::plugin_registry_probe::PLUGIN_REGISTRY_PROBE_METHODS)
        .chain(crate::path_actions::PATH_ACTION_METHODS)
        .chain(crate::path_actions::DESKTOP_FILES_METHODS)
        .chain(MODEL_METHODS)
        .chain(crate::commands::COMMANDS_METHODS)
        .chain(crate::product_analytics::PRODUCT_ANALYTICS_METHODS)
        .chain(crate::session_status::SESSION_STATUS_METHODS)
        .chain(crate::message_feedback::MESSAGE_FEEDBACK_METHODS)
        .chain(crate::permission_presets::PERMISSION_PRESETS_METHODS)
        .chain(crate::agent_presets::AGENT_PRESETS_METHODS)
        .chain(crate::remote_access::REMOTE_ACCESS_METHODS)
        .chain(crate::jobs::JOBS_METHODS)
        .chain(crate::mcp_manager::MCP_MANAGER_METHODS)
        .chain(crate::session_references::SESSION_REFERENCE_METHODS)
        .chain(crate::misc_remotes::MISC_METHODS)
        .chain(crate::goals::GOALS_METHODS)
        .chain(crate::schedule_api::SCHEDULE_METHODS)
        .chain(crate::account_api::ACCOUNT_METHODS)
        .chain(crate::terminal_api::TERMINAL_METHODS)
        .chain(crate::dynamic_runner::DYNAMIC_RUNNER_METHODS)
        .chain(crate::unavailable_remotes::UNAVAILABLE_METHODS)
        .chain(crate::llm::LLM_METHODS)
        .chain(crate::web_providers::WEB_PROVIDER_METHODS)
        .chain(crate::skills::SKILLS_METHODS)
        .chain(crate::read_aloud::READ_ALOUD_METHODS)
        .chain(crate::directory_picker::DIRECTORY_PICKER_METHODS)
        .chain(crate::file_references::FILE_REFERENCES_METHODS)
        .chain(crate::file_uploads::FILE_UPLOADS_METHODS)
        .chain(crate::workspace::WORKSPACE_NAMESPACE_METHODS)
        .chain(crate::workspace_files::WORKSPACE_FILES_METHODS)
        .chain(WORKSPACE_METHODS)
        .chain(GATEWAY_METHODS)
}

/// Look one endpoint up across every namespace this host serves.
#[must_use]
pub fn find_method(endpoint: &str) -> Option<&'static MethodSpec> {
    method_specs().find(|spec| spec.endpoint == endpoint)
}

/// Check one decoded argument object against a method's declared fields,
/// reproducing the oracle's `gateway/arguments-invalid` diagnostics.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` for an unexpected or missing field.
pub fn assert_arguments(spec: &MethodSpec, args: &Map<String, Value>) -> Result<(), RpcFailure> {
    let mut unexpected: Vec<String> = args
        .keys()
        .filter(|key| !spec.parameters.contains(&key.as_str()))
        .map(|key| quoted(key))
        .collect();
    unexpected.sort();
    let mut missing: Vec<String> = spec
        .required
        .iter()
        .filter(|parameter| !args.contains_key(**parameter))
        .map(|parameter| quoted(parameter))
        .collect();
    missing.sort();
    if unexpected.is_empty() && missing.is_empty() {
        return Ok(());
    }
    let mut clauses = Vec::new();
    if !missing.is_empty() {
        clauses.push(format!("missing {}", missing.join(", ")));
    }
    if !unexpected.is_empty() {
        clauses.push(format!("unexpected {}", unexpected.join(", ")));
    }
    Err(RpcFailure::gateway(
        "gateway/arguments-invalid",
        spec.endpoint,
        &format!(
            "args fields do not match the descriptor: {}",
            clauses.join("; ")
        ),
    ))
}

/// Read the `request` wire field of a request-shaped method.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is present but not a
/// plain object.
fn optional_request_string(
    spec: &MethodSpec,
    request: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, RpcFailure> {
    match request.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            &format!("request field \"{field}\" must be a string"),
        )),
    }
}

fn default_session_cwd() -> String {
    std::env::current_dir()
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".to_owned())
}

pub fn request_object(
    spec: &MethodSpec,
    args: &Map<String, Value>,
) -> Result<Map<String, Value>, RpcFailure> {
    match args.get("request") {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(object)) => Ok(object.clone()),
        Some(_) => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "args field \"request\" must be a plain object",
        )),
    }
}

/// Required string field of a request object.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is absent or not a string.
pub fn request_string(
    spec: &MethodSpec,
    request: &Map<String, Value>,
    field: &str,
) -> Result<String, RpcFailure> {
    request
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                &format!("request field {} must be a string", quoted(field)),
            )
        })
}

/// Optional non-negative integer field of a request object.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is present but not a
/// non-negative integer.
pub fn optional_count(
    spec: &MethodSpec,
    request: &Map<String, Value>,
    field: &str,
) -> Result<Option<usize>, RpcFailure> {
    match request.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map_or_else(
            || {
                Err(RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    &format!(
                        "request field {} must be a non-negative integer",
                        quoted(field)
                    ),
                ))
            },
            |count| Ok(Some(usize::try_from(count).unwrap_or(usize::MAX))),
        ),
    }
}

/// Required non-empty string argument of a positional method.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is absent or not a string.
pub fn required_arg(
    spec: &MethodSpec,
    args: &Map<String, Value>,
    field: &str,
) -> Result<String, RpcFailure> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                &format!("args field {} must be a string", quoted(field)),
            )
        })
}

/// Required plain-object argument of a positional method.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is absent or not a plain
/// object.
pub fn required_object_arg(
    spec: &MethodSpec,
    args: &Map<String, Value>,
    field: &str,
) -> Result<Value, RpcFailure> {
    match args.get(field) {
        Some(value @ Value::Object(_)) => Ok(value.clone()),
        _ => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            &format!("args field {} must be a plain object", quoted(field)),
        )),
    }
}

/// Optional revision fence of a settings write.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is present but not a
/// non-negative integer.
pub fn expected_revision(
    spec: &MethodSpec,
    args: &Map<String, Value>,
) -> Result<Option<u64>, RpcFailure> {
    match args.get("expectedRevision") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                "args field \"expectedRevision\" must be a non-negative integer",
            )
        }),
    }
}

/// Path-addressed edits of one `settings/mutate` call.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the field is absent, is not an
/// array, or carries an entry that is not a `{op, path, value?}` object.
pub fn path_ops(
    spec: &MethodSpec,
    args: &Map<String, Value>,
) -> Result<Vec<dsh_settings::SettingsPathOp>, RpcFailure> {
    let Some(ops) = args.get("ops").and_then(Value::as_array) else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "args field \"ops\" must be an array of path operations",
        ));
    };
    ops.iter()
        .map(|op| {
            serde_json::from_value::<dsh_settings::SettingsPathOp>(op.clone()).map_err(|_| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    "args field \"ops\" must be an array of {op, path, value?} objects",
                )
            })
        })
        .collect()
}

/// Session identity named by a `SessionAddress` request field.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` when the address is absent or malformed,
/// and the subagent diagnostic when it names a child this host cannot open.
pub fn address_session_id(
    spec: &MethodSpec,
    request: &Map<String, Value>,
) -> Result<String, RpcFailure> {
    let Some(address) = request.get("address").and_then(Value::as_object) else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "request field \"address\" must be a plain object",
        ));
    };
    match address.get("kind").and_then(Value::as_str) {
        Some("session") => address
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    "session address requires a string sessionId",
                )
            }),
        Some("subagent") => Err(RpcFailure::new(
            "subagent/catalog-diagnostic",
            "this host cannot open an addressed subagent child",
            json!({ "reason": "unavailable" }),
        )),
        _ => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "session address requires kind \"session\" or \"subagent\"",
        )),
    }
}

/// Decode one `session/prompt` request.
///
/// # Errors
///
/// Returns `gateway/arguments-invalid` for a malformed prompt request.
impl Dispatcher {
    /// Whether one Session's last turn boundary is a start.
    #[must_use]
    pub fn session_running(&self, session_id: &str) -> bool {
        self.sessions
            .artifact(session_id)
            .is_ok_and(|artifact| session_running(&artifact))
    }

    /// Open the `session/observeProjections` stream and return its cancellation.
    ///
    /// # Errors
    ///
    /// A malformed request or an unknown Session.
    pub fn open_projections(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> Result<CancellationToken, RpcFailure> {
        let session_id = args
            .get("request")
            .and_then(Value::as_object)
            .and_then(|request| request.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    endpoint,
                    "request field \"sessionId\" must be a string",
                )
            })?;
        let artifact = self.sessions.artifact(&session_id).map_err(|_| {
            RpcFailure::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )
        })?;
        let sessions = Arc::clone(&self.sessions);
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        tokio::spawn(async move {
            let mut last_cursor = artifact_seq(&artifact);
            let mut last_values = session_projection_values(&artifact);
            if sender
                .send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": { "type": "ready" },
                }))
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {
                        let Ok(artifact) = sessions.artifact(&session_id) else {
                            return;
                        };
                        let cursor = artifact_seq(&artifact);
                        if cursor == last_cursor {
                            continue;
                        }
                        let values = session_projection_values(&artifact);
                        let changes: Vec<Value> = values
                            .iter()
                            .filter(|(key, value)| last_values.get(*key) != Some(*value))
                            .map(|(key, value)| json!({ "key": key, "val": value }))
                            .collect();
                        last_cursor = cursor;
                        last_values = values;
                        if changes.is_empty() {
                            continue;
                        }
                        if sender
                            .send(json!({
                                "type": "item",
                                "streamId": stream_id,
                                "value": {
                                    "type": "projection",
                                    "seq": cursor,
                                    "changes": changes,
                                },
                            }))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        });
        Ok(cancellation)
    }
}

fn session_projection_values(artifact: &dsh_session::SessionArtifact) -> Map<String, Value> {
    let mut values = Map::new();
    if let Some(cwd) = &artifact.header.cwd {
        values.insert("workingDirectory".to_owned(), json!(cwd));
    }
    let (preset, commitment, _) = crate::agent_presets::agent_preset_state(artifact);
    values.insert(
        "agentPreset".to_owned(),
        preset.map_or(Value::Null, Value::String),
    );
    values.insert(
        "agentPresetSelectable".to_owned(),
        Value::Bool(commitment != "started"),
    );
    if let Some(title) = latest_session_title(artifact) {
        values.insert("title".to_owned(), json!(title));
    }
    values.insert(
        "modelSelection".to_owned(),
        model_selection_projection(artifact),
    );
    let current_permission = artifact
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "permission/preset")
        .and_then(|event| event.data.get("preset"))
        .and_then(Value::as_str)
        .unwrap_or("workspace-write");
    values.insert(
        "permissions".to_owned(),
        json!({ "currentValue": current_permission }),
    );
    values.insert(
        "userQuestions".to_owned(),
        user_questions_projection(artifact),
    );
    values
}

/// Fold pending `ask_user_question` calls into the `userQuestions` projection.
///
/// The browser renders its answer card from this projection; the tool call is
/// in the log before the tool waits, and its result settles the card.
fn user_questions_projection(artifact: &dsh_session::SessionArtifact) -> Value {
    let settled: std::collections::HashSet<&str> = artifact
        .events
        .iter()
        .filter(|event| event.event_type == "tool/result")
        .filter_map(|event| {
            event
                .data
                .get("message")
                .and_then(|message| message.get("toolCallId"))
                .and_then(Value::as_str)
        })
        .collect();
    let mut active = Vec::new();
    for event in &artifact.events {
        if event.event_type != "tool/call"
            || event.data.get("name").and_then(Value::as_str) != Some("ask_user_question")
        {
            continue;
        }
        let Some(call_id) = event.data.get("callId").and_then(Value::as_str) else {
            continue;
        };
        if settled.contains(call_id) {
            continue;
        }
        let Some(arguments) = event.data.get("arguments").and_then(Value::as_str) else {
            continue;
        };
        let Ok(arguments) = serde_json::from_str::<Value>(arguments) else {
            continue;
        };
        let Some(questions) = arguments.get("questions").cloned() else {
            continue;
        };
        active.push(json!({
            "callId": call_id,
            "questions": questions,
            // The Rust host has no sidecar waterfall claim, so the Client
            // cannot create an `open` card from a forwarded request. Mark the
            // call continued so the projection path creates the answer card
            // and routes the answer through userQuestions/answer.
            "state": "continued",
        }));
    }
    json!({ "active": active, "settled": [] })
}

/// Fold the durable `model/selection` and `request/header` events into the
/// oracle `modelSelection` projection (`{lastUsed, next}`).
fn model_selection_projection(artifact: &dsh_session::SessionArtifact) -> Value {
    let mut last_used: Option<Value> = None;
    let mut pending: Option<Value> = None;
    for event in &artifact.events {
        if event.event_type == "model/selection" {
            if let Some(selection) = selection_value(&event.data) {
                pending = Some(selection);
            }
        } else if event.event_type == "request/header" {
            let Some(header) = event.data.get("header") else {
                continue;
            };
            let Some(mut selection) = header.get("config").and_then(selection_value) else {
                continue;
            };
            let defaulted_effort = header
                .get("adapterDefaults")
                .and_then(|defaults| defaults.get("reasoningEffort"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if defaulted_effort && let Some(object) = selection.as_object_mut() {
                object.remove("reasoningEffort");
            }
            if pending.as_ref() == Some(&selection) {
                pending = None;
            }
            last_used = Some(selection);
        }
    }
    let next = pending.clone().or_else(|| last_used.clone());
    json!({ "lastUsed": last_used, "next": next })
}

fn selection_value(data: &Value) -> Option<Value> {
    let provider = data.get("provider")?.as_str()?;
    let model = data.get("model")?.as_str()?;
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let mut selection = json!({ "provider": provider, "model": model });
    if let Some(effort) = data.get("reasoningEffort").and_then(Value::as_str)
        && !effort.is_empty()
    {
        selection["reasoningEffort"] = json!(effort);
    }
    Some(selection)
}

/// Latest human-authored prompt instant in the folded prefix.
///
/// The list-row codec requires `lastPromptAt` (number or null); a missing key
/// fails its strict schema and hides every persisted Session from the client.
fn latest_prompt_at(artifact: &dsh_session::SessionArtifact) -> Option<u64> {
    artifact
        .events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "user/message"
                && event
                    .data
                    .get("source")
                    .and_then(|source| source.get("kind"))
                    .and_then(serde_json::Value::as_str)
                    == Some("user")
        })
        .map(|event| event.time)
}

fn latest_session_title(artifact: &dsh_session::SessionArtifact) -> Option<String> {
    artifact
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "session/title")
        .and_then(|event| event.data.get("title"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn normalize_search_query(query: &str) -> Result<String, RpcFailure> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            "session search query must not be empty",
            json!({}),
        ));
    }
    if trimmed.encode_utf16().count() > crate::sessions::SESSION_SEARCH_QUERY_MAX_UTF16 {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            format!(
                "session search query must contain at most {} UTF-16 code units",
                crate::sessions::SESSION_SEARCH_QUERY_MAX_UTF16
            ),
            json!({}),
        ));
    }
    if trimmed.contains('\0') {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            "session search query must not contain NUL",
            json!({}),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Resolve `{type:"file", receiptId}` prompt parts into durable attachment refs.
///
/// # Errors
///
/// A file part without a resolvable receipt owned by this Session.
pub fn resolve_prompt_content(
    content: Vec<Value>,
    uploads: &crate::file_uploads::FileUploadsApi,
    session_id: &str,
) -> Result<Vec<Value>, RpcFailure> {
    let mut resolved = Vec::with_capacity(content.len());
    for part in content {
        let Some(object) = part.as_object() else {
            resolved.push(part);
            continue;
        };
        if object.get("type").and_then(Value::as_str) != Some("file")
            || object
                .get("attachment")
                .is_some_and(|value| value.is_object())
        {
            resolved.push(part);
            continue;
        }
        let Some(receipt_id) = object.get("receiptId").and_then(Value::as_str) else {
            return Err(RpcFailure::new(
                "session/attachment-invalid",
                "file prompt parts must carry a receiptId or a resolved attachment",
                json!({ "reason": "missing file upload receipt" }),
            ));
        };
        let Some(attachment) = uploads.resolve(session_id, receipt_id) else {
            return Err(RpcFailure::new(
                "session/attachment-invalid",
                format!("file upload receipt {receipt_id:?} is not known to this Session"),
                json!({ "reason": "unknown file upload receipt" }),
            ));
        };
        resolved.push(json!({ "type": "file", "attachment": attachment }));
    }
    Ok(resolved)
}

pub fn decode_prompt(
    spec: &MethodSpec,
    request: &Map<String, Value>,
) -> Result<PromptRequest, RpcFailure> {
    let request_id = request_string(spec, request, "requestId")?;
    let session_id = request_string(spec, request, "sessionId")?;
    let mode = request_string(spec, request, "mode")?;
    if mode != "queue" && mode != "steer" {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "request field \"mode\" must be \"queue\" or \"steer\"",
        ));
    }
    let Some(content) = request.get("content").and_then(Value::as_array) else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "request field \"content\" must be an array",
        ));
    };
    let client_time_zone = request
        .get("clientTimeZone")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(PromptRequest {
        request_id,
        session_id,
        mode,
        content: content.clone(),
        client_time_zone,
    })
}

use crate::market::MarketApi;
use crate::read_aloud::ReadAloudApi;
/// Settings the host serves: one optional provider plus the composed-empty view.
///
/// The view, its namespace projection, and its write classification live in
/// [`crate::settings_view`].
pub use crate::settings_view::SettingsView;

/// One `session/state` wire value.
#[must_use]
pub fn session_state(
    cursor: i64,
    running: bool,
    pending_input: &[&str],
    queue: Option<Value>,
) -> Value {
    json!({
        "cursor": cursor,
        "active": true,
        "running": running,
        "queue": queue.unwrap_or(Value::Null),
        "pendingInput": pending_input,
    })
}

/// Whether the Session's last turn boundary is a `turn/start`.
#[must_use]
pub fn session_running(artifact: &dsh_session::SessionArtifact) -> bool {
    artifact
        .events
        .iter()
        .rev()
        .find(|event| matches!(event.event_type.as_str(), "turn/start" | "turn/end"))
        .is_some_and(|event| event.event_type == "turn/start")
}

/// Default page budget from the oracle's `resolveHistoryRequest`.
pub const DEFAULT_MAX_MESSAGES: usize = 50;

/// Event types the history message budget counts.
const MESSAGE_TYPES: [&str; 2] = ["user/message", "assistant/message"];

/// Minimum messages/turns a page window keeps before cutting at a `turn/start`.
#[derive(Clone, Copy, Debug)]
struct TurnWindow {
    min_messages: usize,
    min_turns: usize,
}

/// Render one `session/follow` opening snapshot.
///
/// The cursor is the inclusive last event sequence (or `-1` for an empty log),
/// which the Client journal compares against the page tail.
#[must_use]
pub fn follow_snapshot(
    artifact: &dsh_session::SessionArtifact,
    records: &[Value],
    has_more: bool,
    assistant_stream: bool,
) -> Value {
    let cursor = artifact_seq(artifact);
    let mut frame = Map::new();
    frame.insert("type".to_owned(), Value::String("snapshot".to_owned()));
    frame.insert("header".to_owned(), wire_header(artifact));
    frame.insert("cursor".to_owned(), json!(cursor));
    frame.insert("records".to_owned(), Value::Array(records.to_vec()));
    frame.insert("hasMore".to_owned(), Value::Bool(has_more));
    frame.insert(
        "projections".to_owned(),
        json!({
            "asOfSeq": cursor,
            "values": session_projection_values(artifact),
        }),
    );
    if assistant_stream {
        frame.insert("assistantStream".to_owned(), json!({ "revision": 0 }));
    }
    Value::Object(frame)
}

/// One inclusive history window, matching the oracle's `paginate`.
///
/// `through` is inclusive and `before` is an exclusive log offset; the message
/// budget counts only append-surface user/assistant messages and a turn window
/// stops at an earlier `turn/start` once it has enough messages and turns.
fn session_window(
    spec: &MethodSpec,
    artifact: &dsh_session::SessionArtifact,
    through: Option<i64>,
    before: Option<usize>,
    max_messages: Option<usize>,
    turn_window: Option<TurnWindow>,
) -> Result<(Vec<Value>, bool, i64), RpcFailure> {
    let cursor = artifact_seq(artifact);
    let through = through.unwrap_or(cursor);
    if through < -1 || through > cursor {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            format!("session history cut {through} exceeds {cursor}"),
            json!({}),
        ));
    }
    if max_messages == Some(0) {
        return Err(RpcFailure::gateway(
            "gateway/bad-request",
            spec.endpoint,
            "request field \"maxMessages\" must be a positive safe integer",
        ));
    }
    let max_messages = max_messages.unwrap_or(DEFAULT_MAX_MESSAGES);
    if let Some(window) = turn_window
        && window.min_messages > max_messages
    {
        return Err(RpcFailure::gateway(
            "gateway/bad-request",
            spec.endpoint,
            "request field \"turnWindow.minMessages\" must be no greater than maxMessages",
        ));
    }
    let end = usize::try_from(through.saturating_add(1).max(0)).unwrap_or(usize::MAX);
    let end = before
        .map_or(end, |before| end.min(before))
        .min(artifact.events.len());
    let mut count = 0usize;
    let mut turns = 0usize;
    let mut cut = 0usize;
    let mut index = end;
    while index > 0 {
        index -= 1;
        let event = &artifact.events[index];
        if let Some(window) = turn_window
            && event.event_type == "turn/start"
        {
            turns += 1;
            if count >= window.min_messages && turns >= window.min_turns {
                cut = index;
                break;
            }
        }
        if !is_message_event(event) {
            continue;
        }
        count += 1;
        let mut group_start = index;
        for source in &event.source_event_seqs {
            let source = usize::try_from(*source).unwrap_or(usize::MAX);
            if source < group_start {
                group_start = source;
            }
        }
        if count >= max_messages {
            cut = group_start.min(end);
            break;
        }
    }
    let records = artifact.events[cut..end].iter().map(wire_record).collect();
    Ok((records, cut > 0, through))
}

fn is_message_event(event: &dsh_session::SessionEvent) -> bool {
    MESSAGE_TYPES.contains(&event.event_type.as_str())
        && matches!(event.surface_op, Some(dsh_session::SurfaceOp::Append))
}

/// Optional inclusive `throughSeq`, which accepts `-1` for an empty cursor.
fn optional_seq(
    spec: &MethodSpec,
    request: &Map<String, Value>,
    field: &str,
) -> Result<Option<i64>, RpcFailure> {
    match request.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_i64().filter(|seq| *seq >= -1).map_or_else(
            || {
                Err(RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    &format!(
                        "request field {} must be an integer greater than or equal to -1",
                        quoted(field)
                    ),
                ))
            },
            |seq| Ok(Some(seq)),
        ),
    }
}

fn parse_turn_window(
    spec: &MethodSpec,
    request: &Map<String, Value>,
) -> Result<Option<TurnWindow>, RpcFailure> {
    let Some(value) = request.get("turnWindow").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(object) = value.as_object() else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "request field \"turnWindow\" must be an object",
        ));
    };
    let positive = |field: &str| -> Result<usize, RpcFailure> {
        object
            .get(field)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    &format!(
                        "request field \"turnWindow.{field}\" must be a positive safe integer"
                    ),
                )
            })
    };
    Ok(Some(TurnWindow {
        min_messages: positive("minMessages")?,
        min_turns: positive("minTurns")?,
    }))
}

/// Result of one unary Remote call.
#[derive(Clone, Debug, PartialEq)]
pub enum CallOutcome {
    /// The business result.
    Value(Value),
    /// A business result whose byte values travel outside the JSON metadata.
    ///
    /// The value carries a `null` placeholder at each attachment's path; the
    /// carrier frames the whole answer as `multipart/form-data` with one
    /// `bytes-<index>` part per attachment and a final `metadata` part.
    Binary {
        /// The result value with `null` placeholders.
        value: Value,
        /// The byte values and the JSON paths they occupied.
        attachments: Vec<BinaryAttachment>,
    },
    /// A successful `void`/optional method with no value on the wire.
    Empty,
    /// A business or boundary failure.
    Failure(RpcFailure),
}

impl CallOutcome {
    /// Project one result onto the `server-response` envelope.
    ///
    /// For a binary result this is the envelope the `metadata` part carries: it
    /// names the attachment table beside the ordinary result.
    #[must_use]
    pub fn envelope(&self, rpc_id: &str) -> Value {
        match self {
            Self::Value(value) => json!({
                "type": "server-response",
                "rpcId": rpc_id,
                "result": { "ok": true, "value": value },
            }),
            Self::Empty => json!({
                "type": "server-response",
                "rpcId": rpc_id,
                "result": { "ok": true },
            }),
            Self::Binary { value, attachments } => {
                crate::binary::binary_metadata(rpc_id, value, attachments)
            }
            Self::Failure(failure) => json!({
                "type": "server-response",
                "rpcId": rpc_id,
                "result": { "ok": false, "error": failure.to_wire() },
            }),
        }
    }

    /// The byte values this outcome carries, when it carries any.
    #[must_use]
    pub fn attachments(&self) -> &[BinaryAttachment] {
        match self {
            Self::Binary { attachments, .. } => attachments,
            Self::Value(_) | Self::Empty | Self::Failure(_) => &[],
        }
    }
}

/// Everything one dispatcher needs.
/// Last-chance dispatcher for Remote namespaces provided by the sidecar.
#[async_trait::async_trait]
pub trait RemoteFallback: Send + Sync + std::fmt::Debug {
    /// Invoke one unary method the Rust gateway does not declare itself.
    ///
    /// # Errors
    ///
    /// Returns the gateway failure when the plugin rejects or cannot serve it.
    async fn invoke(
        &self,
        namespace: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, RpcFailure>;
}

/// Streaming Remote fallback backed by the sidecar's Typert gateway.
#[async_trait::async_trait]
pub trait RemoteStreams: Send + Sync + std::fmt::Debug {
    /// Open one sidecar stream and forward its frames to `sender`.
    ///
    /// # Errors
    ///
    /// Returns the gateway failure when the stream cannot be opened.
    fn open(
        &self,
        stream_id: &str,
        namespace: &str,
        method: &str,
        args: &Value,
        sender: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Result<tokio_util::sync::CancellationToken, RpcFailure>;

    /// Ask the sidecar to stop one stream.
    fn cancel(&self, stream_id: &str);
}

pub struct Dispatcher {
    sessions: Arc<dyn SessionSource>,
    settings: SettingsView,
    credentials: CredentialsApi,
    account: crate::account_api::AccountApi,
    market: MarketApi,
    plugin_manager: crate::plugin_manager::PluginManagerApi,
    plugin_inventory: crate::plugin_inventory::PluginInventoryApi,
    plugin_registry_probe: crate::plugin_registry_probe::PluginRegistryProbeApi,
    commands: crate::commands::CommandsApi,
    skills: crate::skills::SkillsApi,
    session_status: crate::session_status::SessionStatusApi,
    agent_preset_dir: Option<std::path::PathBuf>,
    default_model_path: Option<std::path::PathBuf>,
    account_signed_in: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    schedule: crate::schedule_api::ScheduleApi,
    terminal: crate::terminal_api::TerminalApi,
    read_aloud: ReadAloudApi,
    directory_picker: crate::directory_picker::DirectoryPickerApi,
    file_references: crate::file_references::FileReferencesApi,
    file_uploads: crate::file_uploads::FileUploadsApi,
    workspace: crate::workspace::WorkspaceApi,
    workspace_files: crate::workspace_files::WorkspaceFilesApi,
    workspace_bytes: Option<Arc<dyn WorkspaceBytes>>,
    remote_fallback: Option<Arc<dyn RemoteFallback>>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Dispatcher")
            .field("settings", &self.settings)
            .field("credentials", &self.credentials)
            .field("market", &self.market)
            .field("plugin_manager", &self.plugin_manager)
            .field("plugin_inventory", &self.plugin_inventory)
            .field("plugin_registry_probe", &self.plugin_registry_probe)
            .field("commands", &self.commands)
            .field("skills", &self.skills)
            .field("session_status", &self.session_status)
            .field("agent_preset_dir", &self.agent_preset_dir)
            .field("default_model_path", &self.default_model_path)
            .field("account_signed_in", &self.account_signed_in.is_some())
            .field("schedule", &self.schedule)
            .field("terminal", &self.terminal)
            .field("read_aloud", &self.read_aloud)
            .field("directory_picker", &self.directory_picker)
            .field("file_references", &self.file_references)
            .field("file_uploads", &self.file_uploads)
            .field("workspace", &self.workspace)
            .field("workspace_files", &self.workspace_files)
            .field("workspace_bytes", &self.workspace_bytes.is_some())
            .field("remote_fallback", &self.remote_fallback.is_some())
            .finish_non_exhaustive()
    }
}

impl Dispatcher {
    /// Build a dispatcher over one session source.
    #[must_use]
    pub fn new(sessions: Arc<dyn SessionSource>, settings: SettingsView) -> Self {
        Self {
            sessions,
            settings,
            credentials: CredentialsApi::unavailable(),
            account: crate::account_api::AccountApi::unavailable(),
            market: MarketApi::unavailable(),
            plugin_manager: crate::plugin_manager::PluginManagerApi::unavailable(),
            plugin_inventory: crate::plugin_inventory::PluginInventoryApi::unavailable(),
            plugin_registry_probe: crate::plugin_registry_probe::PluginRegistryProbeApi::disabled(),
            commands: crate::commands::CommandsApi::unavailable(),
            skills: crate::skills::SkillsApi::unavailable(),
            session_status: crate::session_status::SessionStatusApi::new(),
            agent_preset_dir: None,
            default_model_path: None,
            account_signed_in: None,
            schedule: crate::schedule_api::ScheduleApi::unavailable(),
            terminal: crate::terminal_api::TerminalApi::new(),
            read_aloud: ReadAloudApi::unavailable(),
            directory_picker: crate::directory_picker::DirectoryPickerApi::unavailable(),
            file_references: crate::file_references::FileReferencesApi::unavailable(),
            file_uploads: crate::file_uploads::FileUploadsApi::unavailable(),
            workspace: crate::workspace::WorkspaceApi::unavailable(),
            workspace_files: crate::workspace_files::WorkspaceFilesApi::unavailable(),
            workspace_bytes: None,
            remote_fallback: None,
        }
    }

    /// Route undeclared Remote namespaces to the sidecar gateway.
    #[must_use]
    pub fn with_remote_fallback(mut self, fallback: Arc<dyn RemoteFallback>) -> Self {
        self.remote_fallback = Some(fallback);
        self
    }

    /// Mount the `terminal` namespace over one PTY service.
    #[must_use]
    pub fn with_terminal(mut self, terminal: crate::terminal_api::TerminalApi) -> Self {
        self.terminal = terminal;
        self
    }

    /// Mount the `schedule` namespace over one host service.
    #[must_use]
    pub fn with_schedule(mut self, schedule: crate::schedule_api::ScheduleApi) -> Self {
        self.schedule = schedule;
        self
    }

    /// Point the `agentPresets/read` content at one shipped preset directory.
    #[must_use]
    pub fn with_agent_preset_dir(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.agent_preset_dir = Some(dir.into());
        self
    }

    /// Persist the default model selection at one path.
    #[must_use]
    pub fn with_default_model_path(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.default_model_path = Some(path.into());
        self
    }

    /// Probe whether the DeepSeek account route is signed in.
    #[must_use]
    pub fn with_account_probe(mut self, probe: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        self.account_signed_in = Some(probe);
        self
    }

    /// Mount the `sessionStatus` read-status namespace.
    #[must_use]
    pub fn with_session_status(
        mut self,
        session_status: crate::session_status::SessionStatusApi,
    ) -> Self {
        self.session_status = session_status;
        self
    }

    /// Mount the `skills` namespace over one catalog.
    #[must_use]
    pub fn with_skills(mut self, skills: crate::skills::SkillsApi) -> Self {
        self.skills = skills;
        self
    }

    /// Mount the `commands` namespace over one registry.
    #[must_use]
    pub fn with_commands(mut self, commands: crate::commands::CommandsApi) -> Self {
        self.commands = commands;
        self
    }

    /// Mount the `pluginRegistryProbe` namespace.
    #[must_use]
    pub fn with_plugin_registry_probe(
        mut self,
        plugin_registry_probe: crate::plugin_registry_probe::PluginRegistryProbeApi,
    ) -> Self {
        self.plugin_registry_probe = plugin_registry_probe;
        self
    }

    /// Mount the `pluginInventory` namespace over one projection.
    #[must_use]
    pub fn with_plugin_inventory(
        mut self,
        plugin_inventory: crate::plugin_inventory::PluginInventoryApi,
    ) -> Self {
        self.plugin_inventory = plugin_inventory;
        self
    }

    /// Mount the `directoryPicker` namespace over one composed backend.
    #[must_use]
    pub fn with_directory_picker(
        mut self,
        directory_picker: crate::directory_picker::DirectoryPickerApi,
    ) -> Self {
        self.directory_picker = directory_picker;
        self
    }

    /// Mount the `fileReferences` namespace over one provider.
    #[must_use]
    pub fn with_file_references(
        mut self,
        file_references: crate::file_references::FileReferencesApi,
    ) -> Self {
        self.file_references = file_references;
        self
    }

    /// Mount the `fileUploads` namespace over one attachment store.
    #[must_use]
    pub fn with_file_uploads(mut self, file_uploads: crate::file_uploads::FileUploadsApi) -> Self {
        self.file_uploads = file_uploads;
        self
    }

    /// Mount the `workspace` namespace over one registry.
    #[must_use]
    pub fn with_workspace(mut self, workspace: crate::workspace::WorkspaceApi) -> Self {
        self.workspace = workspace;
        self
    }

    /// Mount the `workspaceFiles` text/listing namespace over one source.
    #[must_use]
    pub fn with_workspace_files(
        mut self,
        workspace_files: crate::workspace_files::WorkspaceFilesApi,
    ) -> Self {
        self.workspace_files = workspace_files;
        self
    }

    /// Mount the `credentials` namespace over one provider.
    #[must_use]
    pub fn with_credentials(mut self, credentials: CredentialsApi) -> Self {
        self.credentials = credentials;
        self
    }

    /// Mount the `account` namespace over one DeepSeek account service.
    #[must_use]
    pub fn with_account(mut self, account: crate::account_api::AccountApi) -> Self {
        self.account = account;
        self
    }

    /// Mount the `pluginMarket` namespace over one market service.
    #[must_use]
    pub fn with_market(mut self, market: MarketApi) -> Self {
        self.market = market;
        self
    }

    /// Mount the `pluginManager` namespace over one bundle source.
    #[must_use]
    pub fn with_plugin_manager(
        mut self,
        plugin_manager: crate::plugin_manager::PluginManagerApi,
    ) -> Self {
        self.plugin_manager = plugin_manager;
        self
    }

    /// Mount the `readAloud` namespace over one controller.
    #[must_use]
    pub fn with_read_aloud(mut self, read_aloud: ReadAloudApi) -> Self {
        self.read_aloud = read_aloud;
        self
    }

    /// Mount the `workspaceFiles/readBytes` endpoint over one byte source.
    #[must_use]
    pub fn with_workspace_bytes(mut self, workspace_bytes: Arc<dyn WorkspaceBytes>) -> Self {
        self.workspace_bytes = Some(workspace_bytes);
        self
    }

    /// The session source behind this dispatcher.
    #[must_use]
    pub fn sessions(&self) -> &Arc<dyn SessionSource> {
        &self.sessions
    }

    /// Settings view this host reports.
    #[must_use]
    pub fn settings(&self) -> &SettingsView {
        &self.settings
    }

    /// The credential namespace this host serves.
    #[must_use]
    pub fn credentials(&self) -> &CredentialsApi {
        &self.credentials
    }

    /// The market namespace this host serves.
    #[must_use]
    pub fn market(&self) -> &MarketApi {
        &self.market
    }

    /// The plugin-manager namespace this host serves.
    #[must_use]
    pub fn plugin_manager(&self) -> &crate::plugin_manager::PluginManagerApi {
        &self.plugin_manager
    }

    /// The plugin-inventory namespace this host serves.
    #[must_use]
    pub fn plugin_inventory(&self) -> &crate::plugin_inventory::PluginInventoryApi {
        &self.plugin_inventory
    }

    /// The registry-probe namespace this host serves.
    #[must_use]
    pub fn plugin_registry_probe(&self) -> &crate::plugin_registry_probe::PluginRegistryProbeApi {
        &self.plugin_registry_probe
    }

    /// The command namespace this host serves.
    #[must_use]
    pub fn commands(&self) -> &crate::commands::CommandsApi {
        &self.commands
    }

    /// The skill namespace this host serves.
    #[must_use]
    pub fn skills(&self) -> &crate::skills::SkillsApi {
        &self.skills
    }

    /// The Session-status namespace this host serves.
    #[must_use]
    pub fn session_status(&self) -> &crate::session_status::SessionStatusApi {
        &self.session_status
    }

    /// The schedule namespace this host serves.
    #[must_use]
    pub fn schedule(&self) -> &crate::schedule_api::ScheduleApi {
        &self.schedule
    }

    /// The terminal namespace this host serves.
    #[must_use]
    pub fn terminal(&self) -> &crate::terminal_api::TerminalApi {
        &self.terminal
    }

    /// The read-aloud namespace this host serves.
    #[must_use]
    pub fn read_aloud(&self) -> &ReadAloudApi {
        &self.read_aloud
    }

    /// The directory-picker namespace this host serves.
    #[must_use]
    pub fn directory_picker(&self) -> &crate::directory_picker::DirectoryPickerApi {
        &self.directory_picker
    }

    /// The file-reference namespace this host serves.
    #[must_use]
    pub fn file_references(&self) -> &crate::file_references::FileReferencesApi {
        &self.file_references
    }

    /// The file-upload namespace this host serves.
    #[must_use]
    pub fn file_uploads(&self) -> &crate::file_uploads::FileUploadsApi {
        &self.file_uploads
    }

    /// The Workspace namespace this host serves.
    #[must_use]
    pub fn workspace(&self) -> &crate::workspace::WorkspaceApi {
        &self.workspace
    }

    /// The `workspaceFiles` text/listing namespace this host serves.
    #[must_use]
    pub fn workspace_files(&self) -> &crate::workspace_files::WorkspaceFilesApi {
        &self.workspace_files
    }

    /// Dispatch one unary endpoint.
    pub async fn call(&self, endpoint: &str, payload: Option<&Value>) -> CallOutcome {
        match self.try_call(endpoint, payload).await {
            Ok(outcome) => outcome,
            Err(failure) => CallOutcome::Failure(failure),
        }
    }

    async fn try_call(
        &self,
        endpoint: &str,
        payload: Option<&Value>,
    ) -> Result<CallOutcome, RpcFailure> {
        if endpoint == workspace_bytes::READ_BYTES_ENDPOINT {
            return self.call_read_bytes(endpoint, payload);
        }
        let value = self.try_call_value(endpoint, payload).await?;
        if value.is_null()
            && matches!(
                endpoint,
                "workspace/initializeDefault"
                    | "session/initializeDefaultModel"
                    | "models/initializeDefaultModel"
            )
        {
            return Ok(CallOutcome::Empty);
        }
        Ok(CallOutcome::Value(value))
    }

    /// One binary endpoint: the same descriptor checks as every unary method,
    /// then the byte answer the carrier frames.
    fn call_read_bytes(
        &self,
        endpoint: &str,
        payload: Option<&Value>,
    ) -> Result<CallOutcome, RpcFailure> {
        let spec = find_method(endpoint).expect("workspaceFiles/readBytes is declared");
        if spec.stream {
            return Err(RpcFailure::gateway(
                "gateway/signature-invalid",
                endpoint,
                "stream Remote methods must be opened through the stream carrier",
            ));
        }
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = workspace_bytes::decode_read_bytes(&args)?;
        let Some(source) = &self.workspace_bytes else {
            // The oracle's gateway exports only the methods a mounted plugin
            // declares, so an uncomposed workspace-files service answers exactly
            // like an unknown endpoint.
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        let answer = source.read_bytes(&request).map_err(RpcFailure::from)?;
        let (value, attachments) = workspace_bytes::framed(answer);
        Ok(CallOutcome::Binary { value, attachments })
    }

    async fn try_call_value(
        &self,
        endpoint: &str,
        payload: Option<&Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(spec) = find_method(endpoint) else {
            let Some(fallback) = &self.remote_fallback else {
                return Err(RpcFailure::gateway(
                    "gateway/invocation-unavailable",
                    endpoint,
                    "no active Remote method exports this endpoint",
                ));
            };
            let Some((namespace, method)) = endpoint.split_once('/') else {
                return Err(RpcFailure::gateway(
                    "gateway/invocation-unavailable",
                    endpoint,
                    "no active Remote method exports this endpoint",
                ));
            };
            let args = decode_payload(payload)?;
            return fallback
                .invoke(namespace, method, &Value::Object(args))
                .await;
        };
        if spec.stream {
            return Err(RpcFailure::gateway(
                "gateway/signature-invalid",
                endpoint,
                "stream Remote methods must be opened through the stream carrier",
            ));
        }
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        match endpoint {
            "session/list" => {
                let rows = self.sessions.list().map_err(RpcFailure::from)?;
                let items: Vec<Value> = rows
                    .iter()
                    .map(|summary| {
                        let mut row = summary.to_wire();
                        if let Ok(artifact) = self.sessions.artifact(&summary.session_id)
                            && let Some(object) = row.as_object_mut()
                        {
                            object.insert("running".to_owned(), json!(session_running(&artifact)));
                            object.insert("agentAvailable".to_owned(), json!(true));
                            let mut values = Map::new();
                            if let Some(title) = latest_session_title(&artifact) {
                                values.insert("title".to_owned(), json!(title));
                            }
                            values.insert(
                                "sessionListMetadata".to_owned(),
                                json!({
                                    "blank": summary.blank,
                                    "lastPromptAt": latest_prompt_at(&artifact),
                                }),
                            );
                            object.insert(
                                "projections".to_owned(),
                                json!({
                                    "kind": "sequenced",
                                    "asOfSeq": artifact_seq(&artifact),
                                    "values": values,
                                }),
                            );
                        }
                        row
                    })
                    .collect();
                Ok(json!({ "items": items }))
            }
            "session/page" | "session/events" => {
                let request = request_object(spec, &args)?;
                let session_id = address_session_id(spec, &request)?;
                let artifact = self.session(&session_id, endpoint)?;
                let through = optional_seq(spec, &request, "throughSeq")?;
                let before = optional_count(spec, &request, "beforeSeq")?;
                let max_messages = optional_count(spec, &request, "maxMessages")?;
                let turn_window = parse_turn_window(spec, &request)?;
                let (records, has_more, cursor) =
                    session_window(spec, &artifact, through, before, max_messages, turn_window)?;
                Ok(json!({
                    "records": records,
                    "hasMore": has_more,
                    "cursor": cursor,
                }))
            }
            "session/state" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let artifact = self.session(&session_id, endpoint)?;
                Ok(session_state(
                    artifact_seq(&artifact),
                    session_running(&artifact),
                    &[],
                    None,
                ))
            }
            "session/prompt" => {
                let request = request_object(spec, &args)?;
                let mut prompt = decode_prompt(spec, &request)?;
                prompt.content =
                    resolve_prompt_content(prompt.content, &self.file_uploads, &prompt.session_id)?;
                self.sessions.prompt(&prompt).map_err(RpcFailure::from)?;
                Ok(json!({ "accepted": true }))
            }
            "session/cancel" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                self.sessions
                    .cancel(&session_id)
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "accepted": true }))
            }
            "skills/list" => self.skills.call(endpoint, &args),
            "agentPresets/list"
            | "agentPresets/read"
            | "agentPresets/select"
            | "agentPresets/composed" => crate::agent_presets::AgentPresetsApi.call(
                &*self.sessions,
                self.agent_preset_dir.as_deref(),
                endpoint,
                &args,
            ),
            "connectorAccounts/start" | "connectorAccounts/cancel" => {
                if let Some(fallback) = &self.remote_fallback {
                    let method = endpoint
                        .split_once('/')
                        .map_or(endpoint, |(_, method)| method);
                    fallback
                        .invoke("connectorAccounts", method, &Value::Object(args.clone()))
                        .await
                } else {
                    crate::unavailable_remotes::UnavailableRemotesApi.call(endpoint, &args)
                }
            }
            "subagents/prompt" | "subagents/interruptByUser" | "subagents/selectModelByUser" => {
                crate::unavailable_remotes::UnavailableRemotesApi.call(endpoint, &args)
            }
            "userQuestions/answer" => {
                if let Some(fallback) = &self.remote_fallback {
                    fallback
                        .invoke("userQuestions", "answer", &Value::Object(args.clone()))
                        .await
                } else {
                    crate::unavailable_remotes::UnavailableRemotesApi.call(endpoint, &args)
                }
            }
            "officeKit/generation"
            | "officeKit/render"
            | "actionCards/act"
            | "pluginRecommendations/describe" => {
                crate::unavailable_remotes::UnavailableRemotesApi.call(endpoint, &args)
            }
            "dynamicCordisRunner/getClientCode"
            | "dynamicCordisRunner/inventory"
            | "dynamicCordisRunner/invoke"
            | "dynamicCordisRunner/reportClientGuardFailure"
            | "dynamicCordisRunner/reportRenderFailure"
            | "dynamicCordisRunner/resolveInspectQuery"
            | "dynamicCordisRunner/resolveRequestRun"
            | "dynamicCordisRunner/runHostHalf"
            | "dynamicCordisRunner/settleUserRun"
            | "dynamicCordisRunner/stopFromPanel"
            | "dynamicCordisRunner/syncInspectManifest"
            | "dynamicCordisRunner/undefineFromPanel" => {
                crate::dynamic_runner::DynamicRunnerApi.call(endpoint, &args)
            }
            "desktopFiles/canOpen" => Ok(crate::path_actions::desktop_files_can_open()),
            "desktopFiles/open" => crate::path_actions::desktop_files_open(&args),
            "desktopFiles/applications" => crate::path_actions::desktop_files_applications(&args),
            "models/catalog" => {
                let view = self.model_catalog_view()?;
                serde_json::to_value(view).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            "models/initializeDefaultModel" => {
                self.initialize_default_model()?;
                Ok(Value::Null)
            }
            "terminal/environment"
            | "terminal/shells"
            | "terminal/list"
            | "terminal/create"
            | "terminal/rename"
            | "terminal/close"
            | "terminal/handBack" => self.terminal.call(endpoint, &args),
            "account/getState"
            | "account/getProfile"
            | "account/getBalance"
            | "account/getNotifications"
            | "account/getNotificationContent"
            | "account/reportNotificationEvent"
            | "account/startSignIn"
            | "account/cancelSignIn"
            | "account/signOut"
            | "account/hasRunningAccountTasks" => self.account.call(endpoint, &args).await,
            "schedule/catalog"
            | "schedule/create"
            | "schedule/deleteInactive"
            | "schedule/deliveryLimits"
            | "schedule/edit"
            | "schedule/history"
            | "schedule/list"
            | "schedule/run"
            | "schedule/view" => self.schedule.call(endpoint, &args),
            "goals/get" | "goals/create" | "goals/edit" | "goals/pause" | "goals/resume"
            | "goals/complete" | "goals/clear" => {
                crate::goals::GoalsApi.call(&*self.sessions, endpoint, &args)
            }
            "sessionFeedback/record" | "agentTeams/setEnabled" => {
                crate::misc_remotes::MiscRemotesApi.call(&*self.sessions, endpoint, &args)
            }
            "sessionReferenceResolver/candidates" => {
                crate::session_references::SessionReferencesApi.call(
                    &*self.sessions,
                    endpoint,
                    &args,
                )
            }
            "mcpManager/probe" | "mcpManager/restart" => {
                crate::mcp_manager::McpManagerApi.call(endpoint, &args)
            }
            "job/kill" => crate::jobs::JobsApi.kill(&args),
            "permissionPresets/catalog" | "permissionPresets/set" => {
                crate::permission_presets::PermissionPresetsApi.call(
                    &*self.sessions,
                    endpoint,
                    &args,
                )
            }
            "messageFeedback/list" | "messageFeedback/put" | "messageFeedback/delete" => {
                crate::message_feedback::MessageFeedbackApi.call(&*self.sessions, endpoint, &args)
            }
            "sessionStatus/mark" => {
                let session_id =
                    args.get("sessionId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            RpcFailure::gateway(
                                "gateway/arguments-invalid",
                                endpoint,
                                "args field \"sessionId\" must be a string",
                            )
                        })?;
                let _ = self.session(session_id, endpoint)?;
                self.session_status.mark(&args)
            }
            "productAnalytics/enabled" | "productAnalytics/report" => {
                crate::product_analytics::ProductAnalyticsApi.call(endpoint, &args)
            }
            "web/listProviders" => crate::web_providers::WebProvidersApi.call(endpoint, &args),
            "llm/listProviders" | "llm/listConfigurableProviders" | "llm/discoverModels" => {
                crate::llm::LlmApi.call(endpoint, &args)
            }
            "commands/list" | "commands/execute" => {
                let agent_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
                    RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        endpoint,
                        "args field \"agentId\" must be a string",
                    )
                })?;
                if self.sessions.artifact(agent_id).is_err() {
                    return Err(RpcFailure::new(
                        "session/not-found",
                        format!("session \"{agent_id}\" not found"),
                        json!({ "sessionId": agent_id }),
                    ));
                }
                if endpoint == "commands/execute"
                    && let Some(line) = args.get("line").and_then(Value::as_str)
                    && let Some((name, raw_input)) = crate::commands::parse_command(line)
                    && name == "permission"
                {
                    let preset = raw_input.trim();
                    if preset.is_empty() {
                        let artifact =
                            self.sessions.artifact(agent_id).map_err(RpcFailure::from)?;
                        let current = artifact
                            .events
                            .iter()
                            .rev()
                            .find(|event| event.event_type == "permission/preset")
                            .and_then(|event| event.data.get("preset"))
                            .and_then(Value::as_str)
                            .unwrap_or("workspace-write");
                        return Ok(json!({
                            "commandId": uuid::Uuid::new_v4().to_string(),
                            "result": {
                                "kind": "success",
                                "text": format!("current preset {current} (available: read-only, workspace-write, danger-full-access)"),
                            },
                        }));
                    }
                    self.sessions
                        .select_permission(agent_id, preset)
                        .map_err(RpcFailure::from)?;
                    return Ok(json!({
                        "commandId": uuid::Uuid::new_v4().to_string(),
                        "result": { "kind": "success", "text": format!("preset {preset}") },
                    }));
                }
                self.commands.call(endpoint, &args).await
            }
            "session/canOpenWorkspacePath" => Ok(crate::path_actions::can_open_value()),
            "session/openWorkspacePath" => {
                crate::path_actions::open_workspace_path(&args, std::env::consts::OS)
            }
            "session/workspacePathApplications" => {
                Ok(crate::path_actions::workspace_path_applications())
            }
            "session/attachment" => {
                let request = request_object(spec, &args)?;
                let _ = request_string(spec, &request, "sessionId")?;
                let attachment = request
                    .get("attachment")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request field \"attachment\" must be a plain object",
                        )
                    })?;
                let attachment_id = attachment
                    .get("attachmentId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request field \"attachment.attachmentId\" must be a string",
                        )
                    })?;
                let bytes = self.file_uploads.read(attachment_id).ok_or_else(|| {
                    RpcFailure::new(
                        "session/attachment-invalid",
                        format!("attachment \"{attachment_id}\" is not stored"),
                        json!({ "attachmentId": attachment_id }),
                    )
                })?;
                use base64::Engine;
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                Ok(json!({ "attachment": attachment, "data": data }))
            }
            "session/updateQueue" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let _ = self.session(&session_id, endpoint)?;
                let item_id = request_string(spec, &request, "itemId")?;
                let kind = request
                    .get("action")
                    .and_then(Value::as_object)
                    .and_then(|action| action.get("kind"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request field \"action.kind\" must be a string",
                        )
                    })?;
                if !matches!(kind, "edit" | "remove" | "steer") {
                    return Err(RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        endpoint,
                        "request field \"action.kind\" must be edit, remove, or steer",
                    ));
                }
                Err(RpcFailure::new(
                    "gateway/bad-request",
                    format!("no pending queue item {item_id:?} is staged in this Session"),
                    json!({ "sessionId": session_id, "itemId": item_id, "kind": kind }),
                ))
            }
            "session/fork" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let at_seq = optional_count(spec, &request, "atSeq")?.map(|seq| seq as u64);
                let origin = match request.get("origin") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(origin)) => Some(origin.clone()),
                    Some(_) => {
                        return Err(RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request field \"origin\" must be a string",
                        ));
                    }
                };
                let child = self
                    .sessions
                    .fork(&session_id, at_seq, origin.as_deref())
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "sessionId": child }))
            }
            "session/selectModel" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let _ = self.session(&session_id, endpoint)?;
                let provider = request_string(spec, &request, "provider")?;
                let model = request_string(spec, &request, "model")?;
                let catalog = dsh_model_catalog::ModelCatalog::from_env().map_err(|error| {
                    RpcFailure::new("model-catalog/invalid-source", error.message(), json!({}))
                })?;
                let resolved = catalog.resolve_model_info(&provider, &model).map_err(|_| {
                    RpcFailure::new(
                        "session/provider-models-unavailable",
                        format!("provider \"{provider}\" has no model \"{model}\""),
                        json!({ "provider": provider }),
                    )
                })?;
                let reasoning_effort = request
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(effort) = &reasoning_effort {
                    let known = resolved.reasoning.as_ref().is_some_and(|reasoning| {
                        reasoning
                            .efforts
                            .iter()
                            .any(|candidate| candidate.id == *effort)
                    });
                    if !known {
                        return Err(RpcFailure::new(
                            "gateway/bad-request",
                            format!("unknown reasoning effort {effort:?} for {provider}/{model}"),
                            json!({ "provider": provider, "model": model }),
                        ));
                    }
                }
                let mut selected = json!({ "provider": provider, "model": model });
                if let Some(effort) = reasoning_effort {
                    selected["reasoningEffort"] = json!(effort);
                }
                self.sessions.select_model(&session_id, &selected)?;
                self.save_default_model(&selected);
                Ok(json!({ "selected": selected }))
            }
            "session/initializeDefaultModel" => {
                if !self.official_model_configured() {
                    let view = self.model_catalog_view()?;
                    if let Some(group) = view
                        .groups
                        .iter()
                        .find(|group| group.id == dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER)
                        && let Some(model) = group.models.first()
                    {
                        self.save_default_model(&json!({
                            "provider": dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER,
                            "model": model.id,
                        }));
                    }
                }
                Ok(Value::Null)
            }
            "session/projections" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let Ok(artifact) = self.sessions.artifact(&session_id) else {
                    return Ok(Value::Null);
                };
                let cursor = artifact_seq(&artifact);
                Ok(json!({
                    "kind": "sequenced",
                    "asOfSeq": cursor,
                    "values": session_projection_values(&artifact),
                }))
            }
            "session/wait" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let artifact = self.session(&session_id, endpoint)?;
                let cursor = artifact_seq(&artifact);
                Ok(json!({
                    "reason": "idle",
                    "state": session_state(cursor, false, &[], None),
                    "output": { "records": [], "truncated": false },
                }))
            }
            "session/search" => {
                let request = request_object(spec, &args)?;
                let query = request_string(spec, &request, "query")?;
                let query = normalize_search_query(&query)?;
                let value = self
                    .sessions
                    .search(&query, crate::sessions::SESSION_SEARCH_RESULT_LIMIT)
                    .map_err(RpcFailure::from)?;
                serde_json::to_value(value).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            "session/create" => {
                let request = request_object(spec, &args)?;
                let workspace_id = optional_request_string(spec, &request, "workspaceId")?;
                let cwd = optional_request_string(spec, &request, "cwd")?;
                if workspace_id.is_some() && cwd.is_some() {
                    return Err(RpcFailure::new(
                        "gateway/bad-request",
                        "session.create accepts workspaceId or cwd, not both",
                        json!({}),
                    ));
                }
                let session_id = optional_request_string(spec, &request, "sessionId")?;
                let agent_preset = optional_request_string(spec, &request, "agentPreset")?;
                let (cwd, attach) = match &workspace_id {
                    Some(workspace_id) => {
                        let path = self.workspace.path_of(workspace_id).ok_or_else(|| {
                            RpcFailure::new(
                                "workspace/not-found",
                                format!("workspace \"{workspace_id}\" not found"),
                                json!({ "workspaceId": workspace_id }),
                            )
                        })?;
                        (path, Some(workspace_id.clone()))
                    }
                    None => (cwd.unwrap_or_else(default_session_cwd), None),
                };
                let created = self
                    .sessions
                    .create(&crate::sessions::CreateSessionRequest {
                        session_id,
                        cwd: cwd.clone(),
                        agent_preset: agent_preset.clone(),
                    })
                    .map_err(RpcFailure::from)?;
                if let Some(workspace_id) = attach {
                    self.workspace
                        .attach_session(&workspace_id, &created.session_id, &cwd)
                        .map_err(|error| {
                            RpcFailure::new(
                                "session/workspace-attach-failed",
                                format!(
                                    "session \"{}\" was created but could not attach to workspace \"{workspace_id}\": {}",
                                    created.session_id, error.message
                                ),
                                json!({
                                    "sessionId": created.session_id,
                                    "workspaceId": workspace_id,
                                }),
                            )
                        })?;
                }
                let mut value = json!({ "sessionId": created.session_id });
                if let Some(preset) = created.agent_preset {
                    value["agentPreset"] = json!(preset);
                }
                Ok(value)
            }
            "session/rename" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let title = request_string(spec, &request, "title")?;
                let renamed = self
                    .sessions
                    .rename(&session_id, &title)
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "title": renamed.title, "seq": renamed.seq }))
            }
            "settings/describe" => Ok(self.settings.describe()),
            "settings/openSettingsDocument" => {
                let path = self.settings.prepare_document().map_err(|error| {
                    RpcFailure::new(
                        "gateway/internal",
                        format!("settings document preparation failed: {error}"),
                        json!({}),
                    )
                })?;
                let plan = crate::path_actions::plan_open(
                    &path,
                    std::env::consts::OS,
                    crate::path_actions::PathAction::Open,
                )
                .map_err(|error| {
                    RpcFailure::new(
                        "gateway/internal",
                        format!("path open failed: {error}"),
                        json!({}),
                    )
                })?;
                crate::path_actions::spawn_open(&plan).map_err(|error| {
                    RpcFailure::new(
                        "gateway/internal",
                        format!("path open failed: {error}"),
                        json!({}),
                    )
                })?;
                Ok(json!({ "opened": true }))
            }
            "session/modelCatalog" => {
                let view = self.model_catalog_view()?;
                serde_json::to_value(view).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            "settings/update" => {
                let ns = required_arg(spec, &args, "ns")?;
                let patch = required_object_arg(spec, &args, "patch")?;
                let expected = expected_revision(spec, &args)?;
                self.settings
                    .write(&ns, &SettingsWrite::Update(patch), expected)
            }
            "settings/replace" => {
                let ns = required_arg(spec, &args, "ns")?;
                let section = required_object_arg(spec, &args, "section")?;
                let expected = expected_revision(spec, &args)?;
                self.settings
                    .write(&ns, &SettingsWrite::Replace(section), expected)
            }
            "settings/mutate" => {
                let ns = required_arg(spec, &args, "ns")?;
                let ops = path_ops(spec, &args)?;
                let expected = expected_revision(spec, &args)?;
                self.settings
                    .write(&ns, &SettingsWrite::Mutate(ops), expected)
            }
            "pluginMarket/listIndexes" | "pluginMarket/search" | "pluginMarket/setIndexes" => {
                return self.market.call(endpoint, &args).await;
            }
            "pluginManager/listBundles"
            | "pluginManager/listVersions"
            | "pluginManager/updateBundle"
            | "pluginManager/setBundleEnabled"
            | "pluginManager/removeBundle"
            | "pluginManager/listPlugins"
            | "pluginManager/registries"
            | "pluginManager/installBundle"
            | "pluginManager/waitForInstall"
            | "pluginManager/cancelInstall"
            | "pluginManager/readBundleDetail"
            | "pluginManager/setPluginEnabled"
            | "pluginManager/inspect" => {
                return self.plugin_manager.call(endpoint, &args).await;
            }
            "readAloud/configure" | "readAloud/plan" => {
                return self.read_aloud.call(endpoint, &args).await;
            }
            "pluginInventory/list" => self.plugin_inventory.call(endpoint, &args),
            "pluginRegistryProbe/fastest" => self.plugin_registry_probe.call(endpoint, &args).await,
            "directoryPicker/pick" | "directoryPicker/list" | "directoryPicker/createDirectory" => {
                self.directory_picker.call(endpoint, &args)
            }
            "fileReferences/list" => self.file_references.call(endpoint, &args),
            "fileUploads/upload" => self.file_uploads.call(endpoint, &args),
            "workspace/initializeDefault"
            | "workspace/create"
            | "workspace/rename"
            | "workspace/delete"
            | "workspace/insertBefore"
            | "workspace/insertSessionBefore"
            | "workspace/archiveSession"
            | "workspace/unarchiveSession"
            | "workspace/pinSession"
            | "workspace/unpinSession" => self.workspace.call(endpoint, &args),
            "workspaceFiles/list"
            | "workspaceFiles/stat"
            | "workspaceFiles/read"
            | "workspaceFiles/search" => self.workspace_files.call(endpoint, &args),
            "credentials/describe" => self.credentials.describe(&args),
            "credentials/set" => self.credentials.set(&args),
            "credentials/unset" => self.credentials.unset(&args),
            workspace_bytes::READ_BYTES_ENDPOINT => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )),
            EVENT_RESULT_ENDPOINT => Err(RpcFailure::new(
                "gateway/invocation-unavailable",
                "the forwarded-event result endpoint is owned by the live stream hub",
                json!({ "endpoint": endpoint }),
            )),
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Validate one stream open.
    ///
    /// # Errors
    ///
    /// Returns `gateway/signature-invalid` when a unary endpoint is opened
    /// through the stream carrier, and `gateway/arguments-invalid` for a
    /// malformed open payload.
    pub fn open_stream(&self, endpoint: &str, payload: Option<&Value>) -> Result<(), RpcFailure> {
        let spec = find_method(endpoint).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )
        })?;
        if !spec.stream {
            return Err(RpcFailure::gateway(
                "gateway/signature-invalid",
                endpoint,
                "unary Remote methods cannot be opened through the stream carrier",
            ));
        }
        let args = decode_payload(payload)?;
        if endpoint == EVENT_STREAM_ENDPOINT {
            if !args.is_empty() {
                return Err(RpcFailure::new(
                    "gateway/arguments-invalid",
                    "typert gateway: $events: forwarded Remote event stream requires an empty args object",
                    json!({ "endpoint": endpoint }),
                ));
            }
            return Ok(());
        }
        assert_arguments(spec, &args)?;
        Ok(())
    }

    /// Opening frames of one `session/follow` stream.
    ///
    /// # Errors
    ///
    /// Returns the failure the stream reports as its terminal `error` frame.
    pub fn follow_frames(&self, payload: Option<&Value>) -> Result<Vec<Value>, RpcFailure> {
        let spec = find_method("session/follow").expect("session/follow is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = request_object(spec, &args)?;
        let session_id = address_session_id(spec, &request)?;
        let artifact = self.session(&session_id, spec.endpoint)?;
        let max_messages = optional_count(spec, &request, "maxMessages")?;
        let turn_window = parse_turn_window(spec, &request)?;
        let assistant_stream = request
            .get("assistantStream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (records, has_more, _cursor) =
            session_window(spec, &artifact, None, None, max_messages, turn_window)?;
        Ok(vec![follow_snapshot(
            &artifact,
            &records,
            has_more,
            assistant_stream,
        )])
    }

    /// Frames of one `session/observeState` opening.
    ///
    /// # Errors
    ///
    /// Returns the failure the stream reports as its terminal `error` frame.
    pub fn observe_state_frames(&self, payload: Option<&Value>) -> Result<Vec<Value>, RpcFailure> {
        let spec = find_method("session/observeState").expect("observeState is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = request_object(spec, &args)?;
        let session_id = request_string(spec, &request, "sessionId")?;
        let artifact = self.session(&session_id, spec.endpoint)?;
        Ok(vec![session_state(
            artifact_seq(&artifact),
            session_running(&artifact),
            &[],
            None,
        )])
    }

    /// Frames of one `session/control` opening.
    ///
    /// # Errors
    ///
    /// Returns the failure the stream reports as its terminal `error` frame.
    pub fn control_frames(&self, payload: Option<&Value>) -> Result<Vec<Value>, RpcFailure> {
        let spec = find_method("session/control").expect("session/control is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        Ok(vec![
            json!({ "type": "baseline", "value": { "projections": {} } }),
        ])
    }

    /// Frames of one `session/observeEvent` opening: readiness only, then the
    /// events committed after it.
    ///
    /// # Errors
    ///
    /// Returns the failure the stream reports as its terminal `error` frame.
    pub fn observe_event_frames(&self, payload: Option<&Value>) -> Result<Vec<Value>, RpcFailure> {
        let spec = find_method("session/observeEvent").expect("observeEvent is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = request_object(spec, &args)?;
        let session_id = address_session_id(spec, &request)?;
        self.session(&session_id, spec.endpoint)?;
        Ok(vec![json!({ "type": "ready" })])
    }

    /// Open the Host-wide `session/control` stream: one complete projection
    /// baseline over every visible Session, then `projection` frames for later
    /// committed events.
    ///
    /// # Errors
    ///
    /// Returns `gateway/arguments-invalid` for a malformed opening.
    pub fn open_control(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> Result<CancellationToken, RpcFailure> {
        let sessions = Arc::clone(&self.sessions);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        tokio::spawn(async move {
            let mut baseline = Map::new();
            let mut last: BTreeMap<String, (i64, Map<String, Value>)> = BTreeMap::new();
            if let Ok(summaries) = sessions.list() {
                for summary in summaries {
                    let Ok(artifact) = sessions.artifact(&summary.session_id) else {
                        continue;
                    };
                    let cursor = artifact_seq(&artifact);
                    let values = session_projection_values(&artifact);
                    baseline.insert(
                        summary.session_id.clone(),
                        json!({ "asOfSeq": cursor, "values": values }),
                    );
                    last.insert(summary.session_id, (cursor, values));
                }
            }
            if sender
                .send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": {
                        "type": "baseline",
                        "value": { "projections": Value::Object(baseline) },
                    },
                }))
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {
                        let Ok(summaries) = sessions.list() else {
                            continue;
                        };
                        for summary in summaries {
                            let Ok(artifact) = sessions.artifact(&summary.session_id) else {
                                continue;
                            };
                            let cursor = artifact_seq(&artifact);
                            let values = session_projection_values(&artifact);
                            // A Session created after this stream opened is not in
                            // the baseline; its first projection reaches the Client
                            // through the follow opening. Sending a negative-seq
                            // frame here made the Client cancel the stream.
                            let Some(previous) = last.get(&summary.session_id).cloned() else {
                                last.insert(summary.session_id.clone(), (cursor, values));
                                continue;
                            };
                            let changes: Vec<Value> = values
                                .iter()
                                .filter(|(key, value)| previous.1.get(*key) != Some(*value))
                                .map(|(key, value)| json!({ "key": key, "val": value }))
                                .collect();
                            last.insert(summary.session_id.clone(), (cursor, values));
                            if changes.is_empty() {
                                continue;
                            }
                            if sender
                                .send(json!({
                                    "type": "item",
                                    "streamId": stream_id,
                                    "value": {
                                        "type": "projection",
                                        "sessionId": summary.session_id,
                                        "seq": cursor,
                                        "changes": changes,
                                    },
                                }))
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            }
        });
        Ok(cancel)
    }

    /// Session identity and first live sequence one event observation needs.
    ///
    /// # Errors
    ///
    /// Returns `gateway/arguments-invalid` for a malformed request.
    pub fn observe_event_session(
        &self,
        payload: Option<&Value>,
    ) -> Result<(String, u64), RpcFailure> {
        let spec = find_method("session/observeEvent").expect("observeEvent is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = request_object(spec, &args)?;
        let session_id = address_session_id(spec, &request)?;
        let artifact = self.session(&session_id, spec.endpoint)?;
        let next = u64::try_from(artifact_seq(&artifact).saturating_add(1)).unwrap_or(0);
        Ok((session_id, next))
    }

    /// Session identity one state stream addresses.
    ///
    /// # Errors
    ///
    /// Returns `gateway/arguments-invalid` for a malformed request.
    pub fn observe_state_id(&self, payload: Option<&Value>) -> Result<String, RpcFailure> {
        let spec = find_method("session/observeState").expect("observeState is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = request_object(spec, &args)?;
        request_string(spec, &request, "sessionId")
    }

    /// Session identity one follow stream addresses.
    ///
    /// # Errors
    ///
    /// Returns `gateway/arguments-invalid` for a malformed request.
    pub fn follow_session_id(&self, payload: Option<&Value>) -> Result<String, RpcFailure> {
        let spec = find_method("session/follow").expect("session/follow is declared");
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let request = request_object(spec, &args)?;
        address_session_id(spec, &request)
    }

    /// Whether a DeepSeek API key can authenticate the official route.
    fn official_model_configured(&self) -> bool {
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.is_empty())
            || self.credentials.configured("DEEPSEEK_API_KEY")
    }

    /// Provider routes the deployment can authenticate.
    ///
    /// The oracle projects the live `llm.listProviders()` registry, so a route
    /// without a credential contributes no group. A host with no credential
    /// provider keeps the shipped routes for fixtures and onboarding.
    fn available_model_providers(&self) -> Vec<&'static str> {
        if !self.credentials.mounted() && self.account_signed_in.is_none() {
            return vec![
                dsh_model_catalog::DEEPSEEK_OFFICIAL_PROVIDER,
                dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER,
            ];
        }
        let mut providers = Vec::new();
        if self.official_model_configured() {
            providers.push(dsh_model_catalog::DEEPSEEK_OFFICIAL_PROVIDER);
        }
        if self.account_signed_in.as_ref().is_some_and(|probe| probe()) {
            providers.push(dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER);
        }
        if providers.is_empty() {
            // Onboarding shows the API-key route before a key is stored.
            providers.push(dsh_model_catalog::DEEPSEEK_OFFICIAL_PROVIDER);
        }
        providers
    }

    /// Read the persisted default selection, if this host has one.
    fn stored_default_model(&self) -> Option<dsh_model_catalog::ModelSelection> {
        let path = self.default_model_path.as_ref()?;
        let text = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        Some(dsh_model_catalog::ModelSelection {
            provider: value.get("provider")?.as_str()?.to_owned(),
            model: value.get("model")?.as_str()?.to_owned(),
            reasoning_effort: value
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Persist one default selection; a write failure never fails the model
    /// operation that produced it.
    fn save_default_model(&self, selection: &Value) {
        let Some(path) = self.default_model_path.as_ref() else {
            return;
        };
        let mut record = Map::new();
        for key in ["provider", "model", "reasoningEffort"] {
            if let Some(value) = selection.get(key) {
                record.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return;
        }
        if let Ok(text) = serde_json::to_string(&Value::Object(record)) {
            let _ = std::fs::write(path, text);
        }
    }

    /// Whether any API-key provider has a configured credential reference.
    fn provider_api_key_configured(&self) -> Result<bool, RpcFailure> {
        if !self.settings.mounted() || !self.credentials.mounted() {
            return Err(RpcFailure::new(
                "models/provider-credentials-unavailable",
                "provider credentials are unavailable",
                json!({}),
            ));
        }
        let described = self.settings.describe();
        let mut references = Vec::new();
        if let Some(namespaces) = described.get("namespaces").and_then(Value::as_array) {
            for namespace in namespaces {
                let Some(ns) = namespace.get("ns").and_then(Value::as_str) else {
                    continue;
                };
                if !ns.starts_with("llm-") || ns == "llm-deepseek-account" {
                    continue;
                }
                if let Some(reference) = namespace
                    .get("value")
                    .and_then(|value| value.get("apiKeyEnv"))
                    .and_then(Value::as_str)
                    .filter(|reference| !reference.is_empty())
                {
                    references.push(reference.to_owned());
                }
            }
        }
        if references.is_empty() {
            references.push("DEEPSEEK_API_KEY".to_owned());
        }
        Ok(references
            .iter()
            .any(|reference| self.credentials.configured(reference)))
    }

    /// Make the account provider's first model the default when no API key is
    /// configured, preserving an already saved account selection.
    fn initialize_default_model(&self) -> Result<(), RpcFailure> {
        if self.provider_api_key_configured()? {
            return Ok(());
        }
        let view = self.model_catalog_view()?;
        let models = view
            .groups
            .iter()
            .find(|group| group.id == dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER)
            .map(|group| group.models.as_slice())
            .unwrap_or(&[]);
        let Some(model) = models.first() else {
            return Err(RpcFailure::new(
                "models/provider-models-unavailable",
                format!(
                    "provider \"{}\" has no available models",
                    dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER
                ),
                json!({ "provider": dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER }),
            ));
        };
        if let Some(saved) = self.stored_default_model()
            && saved.provider == dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER
            && models.iter().any(|listed| listed.id == saved.model)
        {
            return Ok(());
        }
        let mut selection = json!({
            "provider": dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER,
            "model": model.id,
        });
        if let Some(effort) = model
            .reasoning
            .as_ref()
            .and_then(|reasoning| reasoning.default_effort.as_deref())
        {
            selection["reasoningEffort"] = json!(effort);
        }
        self.save_default_model(&selection);
        Ok(())
    }

    /// Build the browser catalog over the routes this deployment can mount.
    fn model_catalog_view(&self) -> Result<dsh_model_catalog::ModelCatalogView, RpcFailure> {
        let catalog = dsh_model_catalog::ModelCatalog::from_env().map_err(|error| {
            RpcFailure::new("model-catalog/invalid-source", error.message(), json!({}))
        })?;
        let providers = self.available_model_providers();
        let mut view = catalog.view_for(&providers);
        let offered = |selection: &dsh_model_catalog::ModelSelection| {
            view.groups.iter().any(|group| {
                group.id == selection.provider
                    && group.models.iter().any(|model| model.id == selection.model)
            })
        };
        if let Some(stored) = self.stored_default_model()
            && offered(&stored)
        {
            view.default = stored;
            return Ok(view);
        }
        if let Some(group) = view
            .groups
            .iter()
            .find(|group| group.id == dsh_model_catalog::DEEPSEEK_OFFICIAL_PROVIDER)
            && let Some(model) = group.models.first()
        {
            view.default = dsh_model_catalog::ModelSelection::new(
                dsh_model_catalog::DEEPSEEK_OFFICIAL_PROVIDER,
                model.id.clone(),
            );
        } else if let Some(group) = view
            .groups
            .iter()
            .find(|group| group.id == dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER)
            && let Some(model) = group.models.first()
        {
            view.default = dsh_model_catalog::ModelSelection::new(
                dsh_model_catalog::DEEPSEEK_ACCOUNT_PROVIDER,
                model.id.clone(),
            );
        }
        Ok(view)
    }

    fn session(
        &self,
        session_id: &str,
        endpoint: &str,
    ) -> Result<dsh_session::SessionArtifact, RpcFailure> {
        self.sessions.artifact(session_id).map_err(|failure| {
            let mut converted = RpcFailure::from(failure);
            if converted.code == "gateway/internal" {
                converted.message = format!("typert gateway: {endpoint}: {}", converted.message);
            }
            converted
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dispatcher() -> Dispatcher {
        Dispatcher::new(
            Arc::new(crate::sessions::MemorySessions::new()),
            SettingsView::unavailable(),
        )
    }

    #[test]
    fn payloads_must_carry_exactly_one_args_object() {
        let failure = decode_payload(Some(&json!({}))).expect_err("empty");
        assert_eq!(failure.code, "gateway/internal");
        assert_eq!(
            failure.message,
            "Remote payload must contain exactly one plain-object args field"
        );
        let failure = decode_payload(Some(&json!({ "args": [], "x": 1 }))).expect_err("bad");
        assert_eq!(failure.code, "gateway/internal");
        assert!(decode_payload(Some(&json!({ "args": {} }))).is_ok());
    }

    #[test]
    fn endpoints_split_into_two_segments() {
        assert_eq!(
            split_endpoint("session/list").expect("ok"),
            ("session", "list")
        );
        let failure = split_endpoint("session").expect_err("short");
        assert_eq!(failure.code, "gateway/internal");
        assert_eq!(failure.message, "invalid Remote endpoint \"session\"");
        assert!(split_endpoint("a/b/c").is_err());
    }

    #[tokio::test]
    async fn unknown_endpoints_report_the_oracle_failure() {
        let outcome = dispatcher()
            .call("nope/nothing", Some(&json!({ "args": {} })))
            .await;
        let CallOutcome::Failure(failure) = outcome else {
            panic!("expected a failure");
        };
        assert_eq!(failure.code, "gateway/invocation-unavailable");
        assert_eq!(
            failure.message,
            "typert gateway: nope/nothing: no active Remote method exports this endpoint"
        );
        assert_eq!(failure.details["endpoint"], "nope/nothing");
    }

    #[derive(Debug)]
    struct EchoFallback;

    #[async_trait::async_trait]
    impl RemoteFallback for EchoFallback {
        async fn invoke(
            &self,
            namespace: &str,
            method: &str,
            args: &Value,
        ) -> Result<Value, RpcFailure> {
            Ok(json!({
                "namespace": namespace,
                "method": method,
                "args": args,
            }))
        }
    }

    #[tokio::test]
    async fn unknown_endpoints_reach_the_sidecar_fallback() {
        let outcome = dispatcher()
            .with_remote_fallback(Arc::new(EchoFallback))
            .call(
                "forgePanel/changesLens",
                Some(&json!({ "args": { "sessionId": "s1" } })),
            )
            .await;
        let CallOutcome::Value(value) = outcome else {
            panic!("expected the fallback value");
        };
        assert_eq!(value["namespace"], json!("forgePanel"));
        assert_eq!(value["method"], json!("changesLens"));
        assert_eq!(value["args"]["sessionId"], json!("s1"));
    }

    #[test]
    fn projects_pending_ask_user_questions() {
        let header = dsh_session::SessionHeader::new(dsh_types::SessionId::new("s1"), 1);
        let call = dsh_session::SessionEvent {
            seq: dsh_types::SessionSeq::new(0),
            time: 1,
            event_type: "tool/call".to_owned(),
            data: json!({
                "turn": 1,
                "step": 1,
                "callId": "call-1",
                "name": "ask_user_question",
                "arguments": "{\"questions\":[{\"id\":\"what\",\"header\":\"h\",\"question\":\"Which one?\",\"options\":[{\"label\":\"A\"}]}]}",
            }),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: None,
        };
        let artifact = dsh_session::SessionArtifact {
            header,
            inherited_event_count: None,
            events: vec![call],
        };
        let projection = user_questions_projection(&artifact);
        assert_eq!(projection["active"][0]["callId"], json!("call-1"));
        assert_eq!(projection["active"][0]["state"], json!("continued"));
        assert_eq!(projection["active"][0]["questions"][0]["id"], json!("what"));
    }

    #[test]
    fn argument_mismatches_report_missing_and_unexpected_fields() {
        let spec = find_method("session/state").expect("declared");
        let failure = assert_arguments(spec, &Map::new()).expect_err("missing");
        assert_eq!(failure.code, "gateway/arguments-invalid");
        assert_eq!(
            failure.message,
            "typert gateway: session/state: args fields do not match the descriptor: missing \"request\""
        );
        let mut args = Map::new();
        args.insert("request".to_owned(), json!({ "sessionId": "s" }));
        args.insert("extra".to_owned(), json!(1));
        let failure = assert_arguments(spec, &args).expect_err("unexpected");
        assert_eq!(
            failure.message,
            "typert gateway: session/state: args fields do not match the descriptor: unexpected \"extra\""
        );
    }

    struct PromptUploads;

    impl crate::file_uploads::FileUploadsSource for PromptUploads {
        fn upload(
            &self,
            _agent_id: &str,
            _request: &Map<String, Value>,
        ) -> Result<Value, crate::file_uploads::FileUploadFailure> {
            Err(crate::file_uploads::FileUploadFailure::new(
                "gateway/internal",
                "not used",
                json!({}),
            ))
        }

        fn resolve(&self, agent_id: &str, receipt_id: &str) -> Option<Value> {
            (agent_id == "s-1" && receipt_id == "r-1")
                .then(|| json!({ "attachmentId": "abc", "name": "notes.txt", "bytes": 5 }))
        }

        fn read(&self, attachment_id: &str) -> Option<Vec<u8>> {
            (attachment_id == "abc").then(|| b"hi".to_vec())
        }
    }

    #[test]
    fn resolves_file_prompt_receipts_and_rejects_unknown_ones() {
        let uploads = crate::file_uploads::FileUploadsApi::new(Arc::new(PromptUploads));
        let resolved = resolve_prompt_content(
            vec![
                json!({ "type": "file", "receiptId": "r-1" }),
                json!({ "type": "text", "text": "look" }),
                json!({ "type": "file", "attachment": { "attachmentId": "x" } }),
            ],
            &uploads,
            "s-1",
        )
        .expect("resolve");
        assert_eq!(resolved[0]["attachment"]["attachmentId"], "abc");
        assert_eq!(resolved[1], json!({ "type": "text", "text": "look" }));
        assert_eq!(resolved[2]["attachment"]["attachmentId"], "x");

        let error = resolve_prompt_content(
            vec![json!({ "type": "file", "receiptId": "missing" })],
            &uploads,
            "s-1",
        )
        .expect_err("unknown receipt");
        assert_eq!(error.code, "session/attachment-invalid");
        let error = resolve_prompt_content(vec![json!({ "type": "file" })], &uploads, "s-1")
            .expect_err("missing receipt");
        assert_eq!(error.code, "session/attachment-invalid");
    }

    #[tokio::test]
    async fn appends_a_resolved_file_content_block() {
        let sessions = crate::sessions::MemorySessions::new();
        let created = sessions
            .create(&crate::sessions::CreateSessionRequest {
                session_id: None,
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            })
            .expect("create");
        sessions
            .prompt(&PromptRequest {
                request_id: "req-1".to_owned(),
                session_id: created.session_id.clone(),
                mode: "queue".to_owned(),
                content: vec![json!({
                    "type": "file",
                    "attachment": { "attachmentId": "abc", "name": "notes.txt", "bytes": 5 },
                })],
                client_time_zone: None,
            })
            .expect("prompt");
        let artifact = sessions.artifact(&created.session_id).expect("artifact");
        let message = artifact
            .events
            .iter()
            .find(|event| event.event_type == "user/message")
            .expect("message");
        assert_eq!(message.data["content"][0]["type"], "file");
        assert_eq!(
            message.data["content"][0]["attachment"]["attachmentId"],
            "abc"
        );
    }

    #[tokio::test]
    async fn creates_renames_and_reads_back_a_session() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        assert!(!session_id.is_empty());

        let renamed = dispatcher
            .call(
                "session/rename",
                Some(&json!({
                    "args": { "request": {
                        "sessionId": session_id,
                        "title": "  Hello\u{1b}[31m  World  ",
                    } },
                })),
            )
            .await;
        let CallOutcome::Value(renamed) = renamed else {
            panic!("expected a rename");
        };
        assert_eq!(renamed["title"], "Hello World");
        assert_eq!(renamed["seq"], 0);
        let state = dispatcher
            .call(
                "session/state",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(state) = state else {
            panic!("expected state");
        };
        assert_eq!(state["cursor"], 0);
    }

    #[tokio::test]
    async fn reads_a_stored_attachment() {
        let dispatcher = dispatcher().with_file_uploads(crate::file_uploads::FileUploadsApi::new(
            Arc::new(PromptUploads),
        ));
        let value = dispatcher
            .call(
                "session/attachment",
                Some(&json!({ "args": { "request": {
                    "sessionId": "s-1",
                    "attachment": { "attachmentId": "abc", "mediaType": "image/png", "bytes": 2 },
                } } })),
            )
            .await;
        let CallOutcome::Value(value) = value else {
            panic!("expected attachment");
        };
        assert_eq!(value["data"], "aGk=");
        assert_eq!(value["attachment"]["attachmentId"], "abc");
        assert_eq!(value["attachment"]["mediaType"], "image/png");

        let missing = dispatcher
            .call(
                "session/attachment",
                Some(&json!({ "args": { "request": {
                    "sessionId": "s-1",
                    "attachment": { "attachmentId": "missing" },
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = missing else {
            panic!("expected invalid attachment");
        };
        assert_eq!(failure.code, "session/attachment-invalid");
    }

    #[tokio::test]
    async fn update_queue_reports_no_pending_item() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        let error = dispatcher
            .call(
                "session/updateQueue",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "itemId": "m-1",
                    "action": { "kind": "remove" },
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = error else {
            panic!("expected a refusal");
        };
        assert_eq!(failure.code, "gateway/bad-request");
        assert_eq!(failure.details["itemId"], "m-1");

        let unknown = dispatcher
            .call(
                "session/updateQueue",
                Some(&json!({ "args": { "request": {
                    "sessionId": "missing",
                    "itemId": "m-1",
                    "action": { "kind": "remove" },
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = unknown else {
            panic!("expected session-conflict");
        };
        assert_eq!(failure.code, "session/conflict");

        let invalid = dispatcher
            .call(
                "session/updateQueue",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "itemId": "m-1",
                    "action": { "kind": "explode" },
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = invalid else {
            panic!("expected arguments-invalid");
        };
        assert_eq!(failure.code, "gateway/arguments-invalid");
    }

    #[tokio::test]
    async fn forks_a_session_prefix() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        dispatcher
            .call(
                "session/prompt",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "requestId": "r-1",
                    "mode": "queue",
                    "content": [{ "type": "text", "text": "hello" }],
                } } })),
            )
            .await;
        dispatcher
            .call(
                "session/rename",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "title": "Forked",
                } } })),
            )
            .await;
        let forked = dispatcher
            .call(
                "session/fork",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(forked) = forked else {
            panic!("expected a fork");
        };
        let child = forked["sessionId"].as_str().expect("id").to_owned();
        assert_ne!(child, session_id);
        let state = dispatcher
            .call(
                "session/state",
                Some(&json!({ "args": { "request": { "sessionId": child.clone() } } })),
            )
            .await;
        let CallOutcome::Value(state) = state else {
            panic!("expected state");
        };
        assert_eq!(state["cursor"], 1);
        let projections = dispatcher
            .call(
                "session/projections",
                Some(&json!({ "args": { "request": { "sessionId": child } } })),
            )
            .await;
        let CallOutcome::Value(projections) = projections else {
            panic!("expected projections");
        };
        assert_eq!(projections["values"]["title"], "Forked");

        let cut = dispatcher
            .call(
                "session/fork",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "atSeq": 0,
                } } })),
            )
            .await;
        let CallOutcome::Value(cut) = cut else {
            panic!("expected cut fork");
        };
        let cut_state = dispatcher
            .call(
                "session/state",
                Some(&json!({ "args": { "request": { "sessionId": cut["sessionId"] } } })),
            )
            .await;
        let CallOutcome::Value(cut_state) = cut_state else {
            panic!("expected state");
        };
        assert_eq!(cut_state["cursor"], 0);

        let too_far = dispatcher
            .call(
                "session/fork",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "atSeq": 99,
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = too_far else {
            panic!("expected refusal");
        };
        assert_eq!(failure.code, "gateway/bad-request");
    }

    #[tokio::test]
    async fn projections_expose_the_model_selection_from_events() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        let before = dispatcher
            .call(
                "session/projections",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(before) = before else {
            panic!("expected projections");
        };
        assert_eq!(
            before["values"]["modelSelection"],
            json!({ "lastUsed": null, "next": null })
        );

        let catalog = dsh_model_catalog::ModelCatalog::from_env().expect("catalog");
        let provider = catalog.providers()[0].id.clone();
        let model = catalog.models(&provider).expect("models")[0].id.clone();
        dispatcher
            .call(
                "session/selectModel",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "provider": provider,
                    "model": model,
                } } })),
            )
            .await;
        let after = dispatcher
            .call(
                "session/projections",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(after) = after else {
            panic!("expected projections");
        };
        assert_eq!(after["values"]["modelSelection"]["lastUsed"], Value::Null);
        assert_eq!(
            after["values"]["modelSelection"]["next"]["provider"],
            provider
        );
        assert_eq!(after["values"]["modelSelection"]["next"]["model"], model);

        let follow = dispatcher
            .follow_frames(Some(&json!({ "args": { "request": {
                "address": { "kind": "session", "sessionId": session_id },
            } } })))
            .expect("follow snapshot");
        assert_eq!(
            follow[0]["projections"]["values"]["modelSelection"]["next"]["model"],
            model
        );
        let cursor = follow[0]["cursor"].as_i64().expect("inclusive cursor");
        assert_eq!(follow[0]["projections"]["asOfSeq"].as_i64(), Some(cursor));
        let records = follow[0]["records"].as_array().expect("records");
        assert_eq!(
            records.last().map(|record| record["event"]["seq"].as_i64()),
            Some(Some(cursor))
        );

        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = dispatcher
            .open_control("control-1", &sender)
            .expect("control");
        let first = receiver.recv().await.expect("baseline");
        assert_eq!(first["value"]["type"], "baseline");
        assert_eq!(
            first["value"]["value"]["projections"][&session_id]["values"]["modelSelection"]["next"]
                ["model"],
            model
        );
        cancellation.cancel();
    }

    #[tokio::test]
    async fn session_events_alias_returns_the_history_page() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        dispatcher
            .call(
                "session/prompt",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "requestId": "r-1",
                    "mode": "queue",
                    "content": [{ "type": "text", "text": "hello" }],
                } } })),
            )
            .await;
        let page = dispatcher
            .call(
                "session/events",
                Some(&json!({ "args": { "request": {
                    "address": { "kind": "session", "sessionId": session_id },
                } } })),
            )
            .await;
        let CallOutcome::Value(page) = page else {
            panic!("expected events page");
        };
        assert_eq!(page["cursor"], 0);
        assert_eq!(page["records"].as_array().expect("records").len(), 1);
        assert_eq!(page["records"][0]["event"]["seq"], 0);

        let empty = dispatcher
            .call(
                "session/events",
                Some(&json!({ "args": { "request": {
                    "address": { "kind": "session", "sessionId": session_id },
                    "throughSeq": -1,
                } } })),
            )
            .await;
        let CallOutcome::Value(empty) = empty else {
            panic!("expected an empty cursor page");
        };
        assert_eq!(empty["cursor"], -1);
        assert_eq!(empty["records"].as_array().expect("records").len(), 0);

        let inclusive = dispatcher
            .call(
                "session/events",
                Some(&json!({ "args": { "request": {
                    "address": { "kind": "session", "sessionId": session_id },
                    "throughSeq": 0,
                    "beforeSeq": 1,
                } } })),
            )
            .await;
        let CallOutcome::Value(inclusive) = inclusive else {
            panic!("expected an inclusive page");
        };
        assert_eq!(inclusive["cursor"], 0);
        assert_eq!(inclusive["records"][0]["event"]["seq"], 0);

        let beyond = dispatcher
            .call(
                "session/events",
                Some(&json!({ "args": { "request": {
                    "address": { "kind": "session", "sessionId": session_id },
                    "throughSeq": 1,
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = beyond else {
            panic!("a cut beyond the log must fail");
        };
        assert_eq!(failure.code, "gateway/bad-request");
    }

    #[tokio::test]
    async fn permission_command_writes_knobs_and_updates_the_projection() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        let executed = dispatcher
            .call(
                "commands/execute",
                Some(&json!({ "args": {
                    "agentId": session_id,
                    "line": "/permission danger-full-access",
                    "submittedAttachments": [],
                } })),
            )
            .await;
        let CallOutcome::Value(executed) = executed else {
            panic!("expected a command result");
        };
        assert_eq!(executed["result"]["kind"], "success");
        let projections = dispatcher
            .call(
                "session/projections",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(projections) = projections else {
            panic!("expected projections");
        };
        assert_eq!(
            projections["values"]["permissions"]["currentValue"],
            "danger-full-access"
        );
    }

    #[tokio::test]
    async fn model_catalog_follows_configured_providers_and_persists_the_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let default_path = dir.path().join("model-default.json");
        let dispatcher = dispatcher()
            .with_account_probe(Arc::new(|| true))
            .with_default_model_path(default_path.clone());

        let catalog = dispatcher
            .call("session/modelCatalog", Some(&json!({ "args": {} })))
            .await;
        let CallOutcome::Value(catalog) = catalog else {
            panic!("expected catalog");
        };
        assert_eq!(catalog["groups"].as_array().expect("groups").len(), 1);
        assert_eq!(catalog["groups"][0]["id"], "deepseek-account");
        assert_eq!(
            catalog["groups"][0]["models"]
                .as_array()
                .expect("models")
                .len(),
            2
        );
        assert_eq!(catalog["default"]["provider"], "deepseek-account");
        assert_eq!(catalog["default"]["model"], "deepseek-flash");
        assert_eq!(
            catalog["groups"][0]["models"][0]["reasoning"]["defaultEffort"],
            "high"
        );

        let initialized = dispatcher
            .call(
                "models/initializeDefaultModel",
                Some(&json!({ "args": {} })),
            )
            .await;
        let CallOutcome::Failure(failure) = initialized else {
            panic!("expected missing credential services to refuse");
        };
        assert_eq!(failure.code, "models/provider-credentials-unavailable");

        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        let selected = dispatcher
            .call(
                "session/selectModel",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "provider": "deepseek-account",
                    "model": "deepseek-v4-pro",
                } } })),
            )
            .await;
        assert!(matches!(selected, CallOutcome::Value(_)));
        let saved = std::fs::read_to_string(&default_path).expect("saved default");
        assert!(saved.contains("deepseek-v4-pro"));
        let catalog = dispatcher
            .call("session/modelCatalog", Some(&json!({ "args": {} })))
            .await;
        let CallOutcome::Value(catalog) = catalog else {
            panic!("expected catalog");
        };
        assert_eq!(catalog["default"]["model"], "deepseek-v4-pro");
    }

    #[tokio::test]
    async fn selects_a_catalog_model_and_refuses_unknown_routes() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        let catalog = dsh_model_catalog::ModelCatalog::from_env().expect("catalog");
        let provider = catalog.providers()[0].id.clone();
        let model = catalog.models(&provider).expect("models")[0].id.clone();
        let selected = dispatcher
            .call(
                "session/selectModel",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "provider": provider,
                    "model": model,
                } } })),
            )
            .await;
        let CallOutcome::Value(selected) = selected else {
            panic!("expected selection");
        };
        assert_eq!(selected["selected"]["provider"], provider);
        assert_eq!(selected["selected"]["model"], model);

        let unknown = dispatcher
            .call(
                "session/selectModel",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "provider": "no-such-provider",
                    "model": "x",
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = unknown else {
            panic!("expected refusal");
        };
        assert_eq!(failure.code, "session/provider-models-unavailable");

        let initialized = dispatcher
            .call(
                "session/initializeDefaultModel",
                Some(&json!({ "args": {} })),
            )
            .await;
        assert!(matches!(initialized, CallOutcome::Empty));
    }

    #[tokio::test]
    async fn serves_sequenced_projections_and_idle_wait() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        dispatcher
            .call(
                "session/rename",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "title": "Projections",
                } } })),
            )
            .await;
        let projections = dispatcher
            .call(
                "session/projections",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(projections) = projections else {
            panic!("expected projections");
        };
        assert_eq!(projections["kind"], "sequenced");
        assert_eq!(projections["values"]["title"], "Projections");
        assert_eq!(projections["values"]["workingDirectory"], "/tmp");
        assert_eq!(projections["asOfSeq"], 0);

        let wait = dispatcher
            .call(
                "session/wait",
                Some(&json!({ "args": { "request": { "sessionId": session_id } } })),
            )
            .await;
        let CallOutcome::Value(wait) = wait else {
            panic!("expected wait");
        };
        assert_eq!(wait["reason"], "idle");
        assert_eq!(wait["state"]["cursor"], 0);
    }

    #[tokio::test]
    async fn searches_session_message_content() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        dispatcher
            .call(
                "session/prompt",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "requestId": "r-1",
                    "mode": "queue",
                    "content": [{ "type": "text", "text": "the quick brown fox" }],
                } } })),
            )
            .await;
        let found = dispatcher
            .call(
                "session/search",
                Some(&json!({ "args": { "request": { "query": "brown" } } })),
            )
            .await;
        let CallOutcome::Value(found) = found else {
            panic!("expected search value");
        };
        assert_eq!(found["items"][0]["sessionId"], session_id);
        assert!(
            found["items"][0]["snippet"]
                .as_str()
                .unwrap()
                .contains("brown")
        );

        let blank = dispatcher
            .call(
                "session/search",
                Some(&json!({ "args": { "request": { "query": "   " } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = blank else {
            panic!("expected a refusal");
        };
        assert_eq!(failure.code, "gateway/bad-request");
    }

    #[tokio::test]
    async fn session_create_validates_location_and_workspace_errors() {
        let dispatcher = dispatcher();
        let conflict = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": {
                    "workspaceId": "w",
                    "cwd": "/tmp",
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = conflict else {
            panic!("expected a conflict");
        };
        assert_eq!(failure.code, "gateway/bad-request");

        let missing = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "workspaceId": "w" } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = missing else {
            panic!("expected a missing workspace");
        };
        assert_eq!(failure.code, "workspace/not-found");
        assert_eq!(failure.details, json!({ "workspaceId": "w" }));
    }

    #[tokio::test]
    async fn rename_normalizes_to_empty_and_reports_title_invalid() {
        let dispatcher = dispatcher();
        let created = dispatcher
            .call(
                "session/create",
                Some(&json!({ "args": { "request": { "cwd": "/tmp" } } })),
            )
            .await;
        let CallOutcome::Value(created) = created else {
            panic!("expected a created session");
        };
        let session_id = created["sessionId"].as_str().expect("id").to_owned();
        let renamed = dispatcher
            .call(
                "session/rename",
                Some(&json!({ "args": { "request": {
                    "sessionId": session_id,
                    "title": "\u{1b}[31m",
                } } })),
            )
            .await;
        let CallOutcome::Failure(failure) = renamed else {
            panic!("expected invalid title");
        };
        assert_eq!(failure.code, "session/title-invalid");
    }

    #[tokio::test]
    async fn stream_and_unary_endpoints_refuse_the_wrong_carrier() {
        let dispatcher = dispatcher();
        let outcome = dispatcher
            .call("session/follow", Some(&empty_event_payload()))
            .await;
        let CallOutcome::Failure(failure) = outcome else {
            panic!("expected a failure");
        };
        assert_eq!(failure.code, "gateway/signature-invalid");
        assert_eq!(
            failure.message,
            "typert gateway: session/follow: stream Remote methods must be opened through the stream carrier"
        );
        let failure = dispatcher
            .open_stream("session/list", Some(&empty_event_payload()))
            .expect_err("unary");
        assert_eq!(failure.code, "gateway/signature-invalid");
        assert_eq!(
            failure.message,
            "typert gateway: session/list: unary Remote methods cannot be opened through the stream carrier"
        );
    }

    #[test]
    fn the_event_stream_requires_an_empty_args_object() {
        let failure = dispatcher()
            .open_stream(
                EVENT_STREAM_ENDPOINT,
                Some(&json!({ "args": { "request": 1 } })),
            )
            .expect_err("non-empty");
        assert_eq!(failure.code, "gateway/arguments-invalid");
        assert_eq!(
            failure.message,
            "typert gateway: $events: forwarded Remote event stream requires an empty args object"
        );
        dispatcher()
            .open_stream(EVENT_STREAM_ENDPOINT, Some(&empty_event_payload()))
            .expect("empty");
    }

    #[tokio::test]
    async fn settings_describe_pins_the_oracle_value() {
        let outcome = dispatcher()
            .call("settings/describe", Some(&json!({ "args": {} })))
            .await;
        assert_eq!(
            outcome,
            CallOutcome::Value(json!({
                "writable": false,
                "hasDocument": true,
                "namespaces": [],
            }))
        );
    }
    #[test]
    fn commands_endpoints_are_registered() {
        assert!(find_method("commands/list").is_some());
        assert!(find_method("commands/execute").is_some());
    }
    #[tokio::test]
    async fn stub_dispatcher_serves_user_questions() {
        let outcome = dispatcher()
            .call(
                "userQuestions/answer",
                Some(&json!({ "args": { "agentId": "s-1", "callId": "c-1", "answer": {} } })),
            )
            .await;
        assert!(
            matches!(outcome, CallOutcome::Value(Value::Bool(false))),
            "{outcome:?}"
        );
    }

    #[test]
    fn stub_endpoints_are_registered() {
        for endpoint in [
            "userQuestions/answer",
            "userQuestions/attachWait",
            "officeKit/generation",
            "officeKit/render",
            "actionCards/act",
            "pluginRecommendations/describe",
            "connectorAccounts/start",
            "subagents/prompt",
        ] {
            assert!(
                find_method(endpoint).is_some(),
                "{endpoint} is not registered"
            );
        }
    }
}
