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
    PromptRequest, SessionFailure, SessionSource, artifact_cursor, projection_baseline,
    wire_header, wire_record,
};
use crate::settings_view::SettingsWrite;
use crate::workspace_bytes::{self, WorkspaceBytes};
use serde_json::{Map, Value, json};
use std::sync::Arc;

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
        endpoint: "session/list",
        parameters: &["request"],
        required: &[],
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

/// Look one endpoint up across every namespace this host serves.
#[must_use]
pub fn find_method(endpoint: &str) -> Option<&'static MethodSpec> {
    SESSION_METHODS
        .iter()
        .chain(SETTINGS_METHODS)
        .chain(CREDENTIAL_METHODS)
        .chain(crate::market::MARKET_METHODS)
        .chain(crate::read_aloud::READ_ALOUD_METHODS)
        .chain(WORKSPACE_METHODS)
        .chain(GATEWAY_METHODS)
        .find(|spec| spec.endpoint == endpoint)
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
pub fn session_state(cursor: u64, pending_input: &[&str], queue: Option<Value>) -> Value {
    json!({
        "cursor": cursor,
        "active": false,
        "running": false,
        "queue": queue.unwrap_or(Value::Null),
        "pendingInput": pending_input,
    })
}

/// Render one `session/follow` opening snapshot.
#[must_use]
pub fn follow_snapshot(
    artifact: &dsh_session::SessionArtifact,
    records: &[Value],
    has_more: bool,
    assistant_stream: bool,
) -> Value {
    let cursor = artifact_cursor(artifact);
    let mut frame = Map::new();
    frame.insert("type".to_owned(), Value::String("snapshot".to_owned()));
    frame.insert("header".to_owned(), wire_header(artifact));
    frame.insert("cursor".to_owned(), json!(cursor));
    frame.insert("records".to_owned(), Value::Array(records.to_vec()));
    frame.insert("hasMore".to_owned(), Value::Bool(has_more));
    frame.insert("projections".to_owned(), projection_baseline(cursor));
    if assistant_stream {
        frame.insert("assistantStream".to_owned(), json!({ "revision": 0 }));
    }
    Value::Object(frame)
}

/// Bounded tail window of one artifact's records.
#[must_use]
pub fn tail_records(
    artifact: &dsh_session::SessionArtifact,
    max_messages: Option<usize>,
) -> (Vec<Value>, bool) {
    let events = &artifact.events;
    let keep = max_messages.map_or(events.len(), |limit| limit.max(1));
    let start = events.len().saturating_sub(keep);
    let records = events[start..].iter().map(wire_record).collect();
    (records, start > 0)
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
            Self::Value(_) | Self::Failure(_) => &[],
        }
    }
}

/// Everything one dispatcher needs.
pub struct Dispatcher {
    sessions: Arc<dyn SessionSource>,
    settings: SettingsView,
    credentials: CredentialsApi,
    market: MarketApi,
    read_aloud: ReadAloudApi,
    workspace_bytes: Option<Arc<dyn WorkspaceBytes>>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Dispatcher")
            .field("settings", &self.settings)
            .field("credentials", &self.credentials)
            .field("market", &self.market)
            .field("read_aloud", &self.read_aloud)
            .field("workspace_bytes", &self.workspace_bytes.is_some())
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
            market: MarketApi::unavailable(),
            read_aloud: ReadAloudApi::unavailable(),
            workspace_bytes: None,
        }
    }

    /// Mount the `credentials` namespace over one provider.
    #[must_use]
    pub fn with_credentials(mut self, credentials: CredentialsApi) -> Self {
        self.credentials = credentials;
        self
    }

    /// Mount the `pluginMarket` namespace over one market service.
    #[must_use]
    pub fn with_market(mut self, market: MarketApi) -> Self {
        self.market = market;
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

    /// The read-aloud namespace this host serves.
    #[must_use]
    pub fn read_aloud(&self) -> &ReadAloudApi {
        &self.read_aloud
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
        self.try_call_value(endpoint, payload)
            .await
            .map(CallOutcome::Value)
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
        let spec = find_method(endpoint).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )
        })?;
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
                    .map(crate::sessions::SessionSummary::to_wire)
                    .collect();
                Ok(json!({ "items": items }))
            }
            "session/page" => {
                let request = request_object(spec, &args)?;
                let session_id = address_session_id(spec, &request)?;
                let artifact = self.session(&session_id, endpoint)?;
                let through = optional_count(spec, &request, "throughSeq")?;
                let before = optional_count(spec, &request, "beforeSeq")?;
                let max_messages = optional_count(spec, &request, "maxMessages")?;
                let cursor = artifact_cursor(&artifact);
                let cut = through
                    .unwrap_or(usize::try_from(cursor).unwrap_or(usize::MAX))
                    .min(artifact.events.len());
                let end = before.map_or(cut, |before| cut.min(before));
                let start = max_messages.map_or(0, |limit| end.saturating_sub(limit.max(1)));
                let records: Vec<Value> = artifact.events[start..end]
                    .iter()
                    .map(wire_record)
                    .collect();
                Ok(json!({
                    "records": records,
                    "hasMore": start > 0,
                    "cursor": cut,
                }))
            }
            "session/state" => {
                let request = request_object(spec, &args)?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let artifact = self.session(&session_id, endpoint)?;
                Ok(session_state(artifact_cursor(&artifact), &[], None))
            }
            "session/prompt" => {
                let request = request_object(spec, &args)?;
                let prompt = decode_prompt(spec, &request)?;
                self.sessions.prompt(&prompt).map_err(RpcFailure::from)?;
                Ok(json!({ "accepted": true }))
            }
            "session/cancel" => {
                let request = request_object(spec, &args)?;
                let _ = request_string(spec, &request, "sessionId")?;
                Ok(json!({ "accepted": true }))
            }
            "session/create" => Err(RpcFailure::new(
                "gateway/invocation-unavailable",
                "this host cannot create a Session: no agent session service is composed",
                json!({ "endpoint": endpoint }),
            )),
            "session/rename" => {
                let request = request_object(spec, &args)?;
                let _ = request_string(spec, &request, "sessionId")?;
                let _ = request_string(spec, &request, "title")?;
                Err(RpcFailure::new(
                    "gateway/invocation-unavailable",
                    "this host cannot rename a Session: no session service is composed",
                    json!({ "endpoint": endpoint }),
                ))
            }
            "settings/describe" => Ok(self.settings.describe()),
            "session/modelCatalog" => {
                let catalog = dsh_model_catalog::ModelCatalog::from_env().map_err(|error| {
                    RpcFailure::new("model-catalog/invalid-source", error.message(), json!({}))
                })?;
                serde_json::to_value(catalog.view()).map_err(|error| {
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
            "readAloud/configure" | "readAloud/plan" => {
                return self.read_aloud.call(endpoint, &args).await;
            }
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
        let assistant_stream = request
            .get("assistantStream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (records, has_more) = tail_records(&artifact, max_messages);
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
        Ok(vec![session_state(artifact_cursor(&artifact), &[], None)])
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
        Ok((session_id, artifact_cursor(&artifact)))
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
}
