//! Loopback HTTP/WS host for the vendored web client.
//!
//! Routes, in the order the oracle's carriers claim them:
//!
//! * `GET /api/health` — the port's liveness probe (the only route that never
//!   requires a credential).
//! * `POST /api/<namespace>/<method>` — the Typert Remote unary channel, with
//!   the `{"type":"client-request"}` / `{"type":"server-response"}` envelopes.
//! * `GET /api/remote.mux` — the multiplexed stream WebSocket.
//! * `GET /connect` — the launch-token exchange for API clients.
//! * `GET|HEAD /plugins/…` — the client-module bundle, source-map, chunk, and
//!   package-asset routes (unauthenticated, like the oracle's route).
//! * everything else — the built client, with the index injected and
//!   authenticated while every other asset stays public.

use crate::auth::{AuthResponse, CONNECT_PATH, IndexOutcome, LaunchAuth};
use crate::binary::render_multipart;
use crate::boot::{BootRelease, owner_injections, render_index};
use crate::client_modules::{
    CLIENT_MODULE_MANIFEST, ClientModuleSource, ClientModuleTable, ManifestClientModules,
    PLUGIN_ROUTE, PluginResponse,
};
use crate::market::MarketApi;
use crate::media::{MediaResponse, serve_file};
use crate::mux::{
    CLOSE_BINARY, CLOSE_BINARY_REASON, CLOSE_INVALID, CLOSE_INVALID_REASON, ClientFrame, Live,
    RemoteEvents, event_frame, parse_client_frame, parse_event_result,
};
use crate::rpc::{
    CallOutcome, Dispatcher, EVENT_RESULT_ENDPOINT, EVENT_STREAM_ENDPOINT, RpcFailure,
    SettingsView, decode_payload, session_state, split_endpoint,
};
use crate::sessions::SessionSource;
use crate::upload::{UploadResponse, handle_upload};
use axum::{
    Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, Path as AxumPath, State as AxumState,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use dsh_plugin_detail::{DetailImageOutcome, DetailImageResponse, detail_image_response};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// API authentication policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebAuth {
    /// No token required.
    Anonymous,
    /// Require `Authorization: Bearer <token>` or `x-dsh-token: <token>`.
    Required(String),
    /// The oracle's loopback host: a launch token in the entry URL minted into
    /// a signed `HttpOnly` cookie, with `/connect` for API credentials.
    LaunchToken(String),
}

/// The route serving images beside a detail document.
pub const DETAIL_FILE_PATH: &str = "/api/plugin-market/detail-file";

/// Server configuration.
#[derive(Clone)]
pub struct WebServerConfig {
    /// Bind address; use port 0 for an ephemeral port.
    pub bind: SocketAddr,
    /// Built frontend directory.
    pub static_dir: PathBuf,
    /// API auth policy.
    pub auth: WebAuth,
    /// Session data the RPC/WS protocol serves.
    pub sessions: Option<Arc<dyn SessionSource>>,
    /// Release identity published in the boot graph.
    pub release: String,
    /// Settings view the `settings` namespace serves.
    pub settings: SettingsView,
    /// Market namespace the `pluginMarket` methods serve.
    pub market: MarketApi,
    /// Read-aloud namespace the `readAloud` methods serve.
    pub read_aloud: crate::read_aloud::ReadAloudApi,
    /// Credential namespace the `credentials` namespace serves.
    pub credentials: crate::credentials::CredentialsApi,
    /// Raw-byte upload service behind `POST /api/session/uploadFileBinary`.
    pub uploads: Option<Arc<dyn crate::upload::FileUploads>>,
    /// Byte source behind `workspaceFiles/readBytes`.
    pub workspace_bytes: Option<Arc<dyn crate::workspace_bytes::WorkspaceBytes>>,
    /// Filesystem provider behind `GET|HEAD /api/file`.
    pub media_files: Option<Arc<dyn crate::media::MediaFiles>>,
    /// Byte bound the `/api/file` route enforces.
    pub media_max_bytes: u64,
    /// Client-module rows behind the `__DSH_BOOT__` graph and `/plugins`.
    ///
    /// `None` serves `client-modules.json` beside the document when that file
    /// exists, and the empty graph otherwise.
    pub client_modules: Option<Arc<dyn ClientModuleSource>>,
}

impl std::fmt::Debug for WebServerConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WebServerConfig")
            .field("bind", &self.bind)
            .field("static_dir", &self.static_dir)
            .field("auth", &self.auth)
            .field("sessions", &self.sessions.is_some())
            .field("release", &self.release)
            .field("settings", &self.settings)
            .field("market", &self.market)
            .field("read_aloud", &self.read_aloud)
            .field("credentials", &self.credentials)
            .field("uploads", &self.uploads.is_some())
            .field("workspace_bytes", &self.workspace_bytes.is_some())
            .field("media_files", &self.media_files.is_some())
            .field("media_max_bytes", &self.media_max_bytes)
            .field("client_modules", &self.client_modules.is_some())
            .finish()
    }
}

impl WebServerConfig {
    /// Build a loopback configuration.
    #[must_use]
    pub fn loopback(static_dir: impl Into<PathBuf>, auth: WebAuth) -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            static_dir: static_dir.into(),
            auth,
            sessions: None,
            release: env!("CARGO_PKG_VERSION").to_owned(),
            settings: SettingsView::unavailable(),
            market: MarketApi::unavailable(),
            read_aloud: crate::read_aloud::ReadAloudApi::unavailable(),
            credentials: crate::credentials::CredentialsApi::unavailable(),
            uploads: None,
            workspace_bytes: None,
            media_files: None,
            media_max_bytes: crate::upload::DEFAULT_MAX_IMAGE_BYTES,
            client_modules: None,
        }
    }

    /// Serve one session source over the protocol.
    #[must_use]
    pub fn with_sessions(mut self, sessions: Arc<dyn SessionSource>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// Publish one release identity in the boot graph.
    #[must_use]
    pub fn with_release(mut self, release: impl Into<String>) -> Self {
        self.release = release.into();
        self
    }

    /// Serve the `settings` namespace over one settings provider.
    #[must_use]
    pub fn with_settings(mut self, settings: SettingsView) -> Self {
        self.settings = settings;
        self
    }

    /// Serve the `pluginMarket` namespace over one market service.
    #[must_use]
    pub fn with_market(mut self, market: MarketApi) -> Self {
        self.market = market;
        self
    }

    /// Serve the `readAloud` namespace over one controller.
    #[must_use]
    pub fn with_read_aloud(mut self, read_aloud: crate::read_aloud::ReadAloudApi) -> Self {
        self.read_aloud = read_aloud;
        self
    }

    /// Serve the `credentials` namespace over one credential provider.
    #[must_use]
    pub fn with_credentials(mut self, credentials: crate::credentials::CredentialsApi) -> Self {
        self.credentials = credentials;
        self
    }

    /// Mount the raw-byte upload route over one upload service.
    #[must_use]
    pub fn with_uploads(mut self, uploads: Arc<dyn crate::upload::FileUploads>) -> Self {
        self.uploads = Some(uploads);
        self
    }

    /// Mount `workspaceFiles/readBytes` over one byte source.
    #[must_use]
    pub fn with_workspace_bytes(
        mut self,
        workspace_bytes: Arc<dyn crate::workspace_bytes::WorkspaceBytes>,
    ) -> Self {
        self.workspace_bytes = Some(workspace_bytes);
        self
    }

    /// Mount `GET|HEAD /api/file` over one filesystem provider.
    #[must_use]
    pub fn with_media_files(mut self, media_files: Arc<dyn crate::media::MediaFiles>) -> Self {
        self.media_files = Some(media_files);
        self
    }

    /// Bound the `/api/file` route to one byte limit.
    #[must_use]
    pub fn with_media_max_bytes(mut self, max_bytes: u64) -> Self {
        self.media_max_bytes = max_bytes;
        self
    }

    /// Serve the boot graph and the `/plugins` routes over one client-module
    /// source.
    #[must_use]
    pub fn with_client_modules(mut self, source: Arc<dyn ClientModuleSource>) -> Self {
        self.client_modules = Some(source);
        self
    }
}

/// A running server.
pub struct WebServerHandle {
    addr: SocketAddr,
    entry_url: String,
    events: Arc<crate::mux::EventHub>,
    remote_events: Arc<RemoteEvents>,
    shutdown: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}

impl WebServerHandle {
    /// Bound address.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Base URL.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// URL the browser should open, carrying the launch token when the host
    /// requires one.
    #[must_use]
    pub fn entry_url(&self) -> &str {
        &self.entry_url
    }

    /// The session-event feed a producer (the agent loop, a tool) publishes to.
    #[must_use]
    pub fn events(&self) -> Arc<crate::mux::EventHub> {
        Arc::clone(&self.events)
    }

    /// The forwarded-event hub that carries approval and question requests.
    #[must_use]
    pub fn remote_events(&self) -> Arc<RemoteEvents> {
        Arc::clone(&self.remote_events)
    }

    /// Stop the server, bounding how long open sockets may delay exit.
    pub async fn shutdown(mut self) {
        self.shutdown.cancel();
        if tokio::time::timeout(Duration::from_secs(2), &mut self.join)
            .await
            .is_err()
        {
            self.join.abort();
            let _ = self.join.await;
        }
    }
}

/// Shared state every handler reads.
pub struct ServerState {
    auth: WebAuth,
    launch: Option<LaunchAuth>,
    dispatcher: Dispatcher,
    events: Arc<crate::mux::EventHub>,
    remote_events: Arc<RemoteEvents>,
    client_modules: Arc<ClientModuleTable>,
    static_dir: PathBuf,
    uploads: Option<Arc<dyn crate::upload::FileUploads>>,
    media_files: Option<Arc<dyn crate::media::MediaFiles>>,
    media_max_bytes: u64,
    shutdown: CancellationToken,
}

impl std::fmt::Debug for ServerState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServerState")
            .field("auth", &self.auth)
            .field("client_modules", &self.client_modules.graph())
            .field("uploads", &self.uploads.is_some())
            .field("media_files", &self.media_files.is_some())
            .finish_non_exhaustive()
    }
}

/// Start the web host.
///
/// # Errors
///
/// Returns an error message when the address cannot be bound.
pub async fn start_server(config: WebServerConfig) -> Result<WebServerHandle, String> {
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|error| format!("cannot bind {}: {error}", config.bind))?;
    let addr = listener
        .local_addr()
        .map_err(|error| format!("cannot read bound address: {error}"))?;
    let sessions: Arc<dyn SessionSource> = config
        .sessions
        .clone()
        .unwrap_or_else(|| Arc::new(crate::sessions::MemorySessions::new()));
    let launch = match &config.auth {
        WebAuth::LaunchToken(token) => Some(LaunchAuth::new(token.clone())),
        _ => None,
    };
    let entry_url = match &launch {
        Some(auth) => auth.authenticated_url(&format!("http://{addr}/")),
        None => format!("http://{addr}/"),
    };
    let events = Arc::new(crate::mux::EventHub::new());
    let remote_events = Arc::new(RemoteEvents::default());
    let shutdown = CancellationToken::new();
    let client_modules = resolve_client_modules(&config)?;
    let dispatcher = Dispatcher::new(sessions, config.settings.clone())
        .with_market(config.market.clone())
        .with_read_aloud(config.read_aloud.clone())
        .with_credentials(config.credentials.clone());
    let dispatcher = match &config.workspace_bytes {
        Some(source) => dispatcher.with_workspace_bytes(Arc::clone(source)),
        None => dispatcher,
    };
    let state = Arc::new(ServerState {
        auth: config.auth,
        launch,
        dispatcher,
        events: Arc::clone(&events),
        remote_events: Arc::clone(&remote_events),
        client_modules,
        static_dir: config.static_dir,
        uploads: config.uploads.clone(),
        media_files: config.media_files.clone(),
        media_max_bytes: config.media_max_bytes,
        shutdown: shutdown.clone(),
    });
    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/remote.mux", get(ws))
        .route(CONNECT_PATH, get(connect))
        .route(
            crate::upload::FILE_UPLOAD_PATH,
            any(upload).layer(DefaultBodyLimit::disable()),
        )
        .route(crate::media::MEDIA_FILE_PATH, any(media_file))
        .route(DETAIL_FILE_PATH, any(detail_file))
        .route("/api/{namespace}/{method}", post(rpc))
        .fallback(client_asset)
        .with_state(state);
    let signal = shutdown.clone();
    let join = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            signal.cancelled().await;
        });
        if let Err(error) = server.await {
            eprintln!("dsh web server: {error}");
        }
    });
    Ok(WebServerHandle {
        addr,
        entry_url,
        events,
        remote_events,
        shutdown,
        join,
    })
}

async fn health() -> axum::Json<Value> {
    axum::Json(json!({"ok": true}))
}

/// Compose the boot graph and the plugin routes from the configured source.
///
/// The default source is `client-modules.json` beside the served document; an
/// absent manifest publishes the empty graph, and the registration facade rows
/// still precede it (the oracle always injects them).
fn resolve_client_modules(config: &WebServerConfig) -> Result<Arc<ClientModuleTable>, String> {
    let release = Some(BootRelease {
        version: config.release.clone(),
        // The oracle's client build fixes its source commit into the Host
        // artifact; the Rust build records the same value at compile time.
        commit: option_env!("DSH_CLIENT_COMMIT_HASH").map(ToOwned::to_owned),
    });
    let table = match &config.client_modules {
        Some(source) => ClientModuleTable::build(release, source.rows()?)?,
        None => {
            let manifest = config.static_dir.join(CLIENT_MODULE_MANIFEST);
            if manifest.is_file() {
                ClientModuleTable::build(release, ManifestClientModules::new(&manifest).rows()?)?
            } else {
                ClientModuleTable::empty(release)
            }
        }
    };
    Ok(Arc::new(table))
}

/// The launch-token exchange for API clients.
async fn connect(
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(auth) = &state.launch else {
        return StatusCode::NOT_FOUND.into_response();
    };
    write_auth_response(auth.authorize_connect(
        "GET",
        uri.path(),
        uri.query().unwrap_or_default(),
        &headers,
        false,
    ))
}

/// The unary Remote channel.
async fn rpc(
    AxumState(state): AxumState<Arc<ServerState>>,
    AxumPath((namespace, method)): AxumPath<(String, String)>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let endpoint = format!("{namespace}/{method}");
    if endpoint == EVENT_RESULT_ENDPOINT {
        return event_result(&state, &headers, &body);
    }
    if split_endpoint(&endpoint).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(response) = admit_index(
        &state,
        &headers,
        "POST",
        uri.path(),
        uri.query().unwrap_or_default(),
    ) {
        return write_auth_response(response);
    }
    let Some((rpc_id, payload)) = decode_request(&body) else {
        return invalid_envelope();
    };
    let outcome = state.dispatcher.call(&endpoint, payload.as_ref()).await;
    if !outcome.attachments().is_empty() {
        // A successful result carrying byte values travels as
        // `multipart/form-data`: one `bytes-<index>` part per value and a final
        // `metadata` part with the envelope and the attachment table.
        let metadata = outcome.envelope(&rpc_id);
        let frames = outcome.attachments();
        let framed = render_multipart(&metadata, frames);
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, framed.content_type)],
            framed.body,
        )
            .into_response();
    }
    axum::Json(outcome.envelope(&rpc_id)).into_response()
}

/// The raw-byte upload route.
async fn upload(
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    method: axum::http::Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(response) = admit_index(
        &state,
        &headers,
        method.as_str(),
        uri.path(),
        uri.query().unwrap_or_default(),
    ) {
        return write_auth_response(response);
    }
    let answer = handle_upload(
        state.uploads.as_ref(),
        &headers,
        method.as_str(),
        uri.query().unwrap_or_default(),
        &body,
    );
    write_upload_response(answer)
}

fn write_upload_response(answer: UploadResponse) -> Response {
    let mut builder = Response::builder().status(answer.status);
    for (name, value) in &answer.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(axum::body::Body::from(answer.body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The bounded file-display route.
async fn media_file(
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    method: axum::http::Method,
    uri: Uri,
) -> Response {
    let name = method.as_str();
    if let Err(response) = admit_index(
        &state,
        &headers,
        name,
        uri.path(),
        uri.query().unwrap_or_default(),
    ) {
        return write_auth_response(response);
    }
    if name != "GET" && name != "HEAD" {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
        )
            .into_response();
    }
    write_media_response(serve_file(
        state.media_files.as_ref(),
        name,
        uri.query().unwrap_or_default(),
        state.media_max_bytes,
    ))
}

/// The detail-document image route.
async fn detail_file(
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    method: axum::http::Method,
    uri: Uri,
) -> Response {
    let name = method.as_str();
    if let Err(response) = admit_index(
        &state,
        &headers,
        name,
        uri.path(),
        uri.query().unwrap_or_default(),
    ) {
        return write_auth_response(response);
    }
    if name != "GET" && name != "HEAD" {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
        )
            .into_response();
    }
    let query = uri.query().unwrap_or_default();
    let cache = state.dispatcher.market().detail_cache_control();
    let answer = match (
        detail_query_param(query, "document"),
        detail_query_param(query, "path"),
    ) {
        (Some(document), Some(path)) => match state
            .dispatcher
            .market()
            .detail_image(&document, &path)
            .await
        {
            Ok(Some(image)) => detail_image_response(DetailImageOutcome::Image(&image), &cache),
            Ok(None) => detail_image_response(DetailImageOutcome::Missing, &cache),
            Err(error) => detail_image_response(DetailImageOutcome::Failure(error.reason), &cache),
        },
        _ => detail_image_response(
            DetailImageOutcome::Failure(dsh_plugin_detail::DetailFailureReason::Invalid),
            &cache,
        ),
    };
    write_detail_response(answer, name == "HEAD")
}

fn detail_query_param(query: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn write_detail_response(answer: DetailImageResponse, head: bool) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(header::CONTENT_TYPE, answer.content_type)
        .header(header::CACHE_CONTROL, answer.cache_control)
        .header("x-content-type-options", answer.x_content_type_options)
        .header("content-security-policy", answer.content_security_policy);
    if head {
        builder = builder.header(header::CONTENT_LENGTH, answer.body.len());
    }
    let body = if head {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from(answer.body)
    };
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn write_media_response(answer: MediaResponse) -> Response {
    let mut builder = Response::builder().status(answer.status);
    for (name, value) in &answer.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(axum::body::Body::from(answer.body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Answer one forwarded-event result through the live stream hub.
fn event_result(state: &ServerState, headers: &HeaderMap, body: &Bytes) -> Response {
    if let Err(response) = admit_index(state, headers, "POST", "/api/$events/result", "") {
        return write_auth_response(response);
    }
    let Some((rpc_id, payload)) = decode_request(body) else {
        return invalid_envelope();
    };
    let args = match decode_payload(payload.as_ref()) {
        Ok(args) => args,
        Err(failure) => {
            return axum::Json(CallOutcome::Failure(failure).envelope(&rpc_id)).into_response();
        }
    };
    let outcome = match parse_event_result(&args) {
        Ok(outcome) => outcome,
        Err(failure) => {
            return axum::Json(CallOutcome::Failure(failure).envelope(&rpc_id)).into_response();
        }
    };
    let result = state.remote_events.resolve(&outcome);
    let response = match result {
        Ok(()) => CallOutcome::Value(Value::Null),
        Err(failure) => CallOutcome::Failure(failure),
    };
    axum::Json(response.envelope(&rpc_id)).into_response()
}

/// Decode one `client-request` envelope.
fn decode_request(body: &Bytes) -> Option<(String, Option<Value>)> {
    let decoded: Value = serde_json::from_slice(body).ok()?;
    let object = decoded.as_object()?;
    if object.get("type").and_then(Value::as_str) != Some("client-request") {
        return None;
    }
    let rpc_id = object.get("rpcId").and_then(Value::as_str)?.to_owned();
    if rpc_id.is_empty() {
        return None;
    }
    Some((rpc_id, object.get("payload").cloned()))
}

fn invalid_envelope() -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "connection: invalid server-response envelope",
    )
        .into_response()
}

/// Admit one index-class request (the document and the API), answering the
/// oracle's own refusal responses.
fn admit_index(
    state: &ServerState,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    query: &str,
) -> Result<(), AuthResponse> {
    match &state.auth {
        WebAuth::Anonymous => Ok(()),
        WebAuth::Required(expected) => {
            let bearer = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "));
            let token = headers
                .get("x-dsh-token")
                .and_then(|value| value.to_str().ok());
            if bearer == Some(expected.as_str()) || token == Some(expected.as_str()) {
                Ok(())
            } else {
                Err(AuthResponse {
                    status: StatusCode::UNAUTHORIZED,
                    headers: Vec::new(),
                    body: "unauthorized".to_owned(),
                })
            }
        }
        WebAuth::LaunchToken(_) => {
            let Some(auth) = &state.launch else {
                return Ok(());
            };
            match auth.authorize_index(method, path, query, headers, false) {
                IndexOutcome::Serve => Ok(()),
                IndexOutcome::Respond(response) => Err(*response),
            }
        }
    }
}

fn write_auth_response(response: AuthResponse) -> Response {
    let mut builder = Response::builder().status(response.status);
    for (name, value) in &response.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(axum::body::Body::from(response.body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The dist root has no such asset.
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

/// Serve one client asset, or the injected index for every non-file path.
async fn client_asset(
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    method: axum::http::Method,
    uri: Uri,
) -> Response {
    let path = uri.path();
    // The API channel never falls back to the document: an unmatched
    // `/api/...` path is a routing error, not a client route.
    if path == "/api" || path.starts_with("/api/") {
        return NOT_FOUND.into_response();
    }
    // The plugin route is unauthenticated and never falls back to the document.
    if path == PLUGIN_ROUTE || path.starts_with("/plugins/") {
        let answer = state.client_modules.respond(
            method.as_str(),
            path,
            uri.query(),
            headers
                .get(header::IF_NONE_MATCH)
                .and_then(|value| value.to_str().ok()),
        );
        return write_plugin_response(answer);
    }
    let Some(target) = resolve_under(&state.static_dir, path) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let is_index =
        path == "/" || path == "/index.html" || (!target.is_file() && !has_extension(path));
    if is_index {
        if let Err(response) = admit_index(
            &state,
            &headers,
            method.as_str(),
            path,
            uri.query().unwrap_or_default(),
        ) {
            return write_auth_response(response);
        }
        return match std::fs::read_to_string(state.static_dir.join("index.html")) {
            Ok(html) => {
                let rows = owner_injections(state.client_modules.graph());
                let body = render_index(&html, &rows);
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    body,
                )
                    .into_response()
            }
            Err(_) => NOT_FOUND.into_response(),
        };
    }
    if !target.is_file() {
        return NOT_FOUND.into_response();
    }
    let Ok(bytes) = std::fs::read(&target) else {
        return NOT_FOUND.into_response();
    };
    let etag = weak_etag(&bytes);
    let cache = [
        (header::CACHE_CONTROL.as_str(), "no-cache".to_owned()),
        (header::ETAG.as_str(), etag.clone()),
    ];
    if method == axum::http::Method::GET
        && headers
            .get(header::IF_NONE_MATCH)
            .and_then(|value| value.to_str().ok())
            == Some(etag.as_str())
    {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        for (name, value) in cache {
            if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
                response.headers_mut().insert(name, value);
            }
        }
        return response;
    }
    let mut response = bytes.into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(content_type(&target)) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    for (name, value) in cache {
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// Write one plugin-route answer: status, then its headers in emission order.
fn write_plugin_response(answer: PluginResponse) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    for (name, value) in &answer.headers {
        builder = builder.header(*name, value.as_str());
    }
    builder
        .body(axum::body::Body::from(answer.body.unwrap_or_default()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Resolve one request path under the dist root, refusing traversal.
pub(crate) fn resolve_under(root: &Path, path: &str) -> Option<PathBuf> {
    let decoded = percent_decode(path);
    let mut resolved = root.to_path_buf();
    let mut depth = 0_usize;
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if depth == 0 {
                    return None;
                }
                resolved.pop();
                depth -= 1;
            }
            other => {
                if other.contains('\\') || other.contains(':') {
                    return None;
                }
                resolved.push(other);
                depth += 1;
            }
        }
    }
    Some(resolved)
}

fn has_extension(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| !extension.is_empty())
}

fn weak_etag(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut encoded = String::new();
    for byte in digest {
        encoded.push_str(&format!("{byte:02x}"));
    }
    format!("W/\"{encoded}\"")
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "gz" => "application/gzip",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub(crate) fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            )
        {
            out.push((high * 16 + low) as u8);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn ws(
    upgrade: WebSocketUpgrade,
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    // The oracle's mux route is registered `auth: 'required'`: a socket is only
    // admitted for an already authenticated peer.
    if let Err(response) = admit_index(
        &state,
        &headers,
        "GET",
        uri.path(),
        uri.query().unwrap_or_default(),
    ) {
        return write_auth_response(response);
    }
    upgrade.on_upgrade(move |socket| handle_socket(socket, state))
}

/// One open logical stream on a socket.
enum StreamState {
    /// A live Session feed: `state` emits whole state values instead of events.
    Session {
        session_id: String,
        cursor: u64,
        state: bool,
    },
    /// The forwarded-event generation.
    Events,
    /// A read-aloud stream driven by its own task.
    ReadAloud {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// Never ends on its own.
    Forever,
}

async fn handle_socket(mut socket: WebSocket, state: Arc<ServerState>) {
    let (frame_sender, mut frame_receiver) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let mut hub = state.events.subscribe();
    let mut event_client: Option<String> = None;
    let mut streams: HashMap<String, StreamState> = HashMap::new();
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + crate::mux::HEARTBEAT_INTERVAL,
        crate::mux::HEARTBEAT_INTERVAL,
    );
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut missed_heartbeats = 0_u8;
    let mut hub_open = true;
    loop {
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => {
                close(&mut socket, 1001, "server shutting down").await;
                break;
            }
            _ = heartbeat.tick() => {
                if missed_heartbeats >= crate::mux::MAX_MISSED_HEARTBEATS {
                    break;
                }
                missed_heartbeats += 1;
                if socket
                    .send(Message::Ping(axum::body::Bytes::new()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Some(frame) = frame_receiver.recv() => {
                if send_text(&mut socket, &frame.to_string()).await.is_err() {
                    break;
                }
            }
            notice = hub.recv(), if hub_open => {
                match notice {
                    Ok(notice) => {
                        for (stream_id, stream) in &streams {
                            let StreamState::Session { session_id, cursor, state: emit_state } = stream else {
                                continue;
                            };
                            if session_id != &notice.session_id
                                || notice.event.seq.get() < *cursor
                            {
                                continue;
                            }
                            let frame = if *emit_state {
                                session_state(notice.event.seq.get().saturating_add(1), &[], None)
                            } else {
                                event_frame(&notice.event)
                            };
                            let _ = frame_sender.send(json!({
                                "type": "item",
                                "streamId": stream_id,
                                "value": frame,
                            }));
                        }
                    }
                    // A lagged reader continues from the newest event, exactly
                    // like a follow that re-reads its gap.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => hub_open = false,
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                missed_heartbeats = 0;
                match message {
                    Message::Text(text) => {
                        let Ok(frame) = parse_client_frame(text.as_str()) else {
                            close(&mut socket, CLOSE_INVALID, CLOSE_INVALID_REASON).await;
                            break;
                        };
                        match apply_frame(&state, &mut streams, &mut event_client, &frame_sender, frame) {
                            Ok(true) => {}
                            Ok(false) => break,
                            Err(()) => {
                                close(&mut socket, CLOSE_INVALID, CLOSE_INVALID_REASON).await;
                                break;
                            }
                        }
                    }
                    Message::Binary(_) => {
                        close(&mut socket, CLOSE_BINARY, CLOSE_BINARY_REASON).await;
                        break;
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
        }
    }
    for stream in streams.values() {
        if let StreamState::ReadAloud { cancellation } = stream {
            cancellation.cancel();
        }
    }
    if let Some(client_id) = event_client {
        state.remote_events.close(&client_id);
    }
}

async fn send_text(socket: &mut WebSocket, text: &str) -> Result<(), ()> {
    socket
        .send(Message::Text(text.to_owned().into()))
        .await
        .map_err(|_| ())
}

async fn close(socket: &mut WebSocket, code: u16, reason: &str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.to_owned().into(),
        })))
        .await;
}

/// Apply one client frame.
///
/// `Ok(false)` means the socket must end without a protocol close;
/// `Err(())` means the frame is a protocol violation the caller closes for.
fn apply_frame(
    state: &Arc<ServerState>,
    streams: &mut HashMap<String, StreamState>,
    event_client: &mut Option<String>,
    frame_sender: &tokio::sync::mpsc::UnboundedSender<Value>,
    frame: ClientFrame,
) -> Result<bool, ()> {
    match frame {
        ClientFrame::Open {
            stream_id,
            endpoint,
            payload,
        } => {
            if streams.contains_key(&stream_id) {
                return Err(());
            }
            if let Err(failure) = state.dispatcher.open_stream(&endpoint, payload.as_ref()) {
                let _ = frame_sender.send(json!({
                    "type": "error",
                    "streamId": stream_id,
                    "error": failure.to_wire(),
                }));
                return Ok(true);
            }
            if endpoint.starts_with("readAloud/") {
                match state.dispatcher.read_aloud().open(
                    &endpoint,
                    payload.as_ref(),
                    &stream_id,
                    frame_sender,
                ) {
                    Ok(cancellation) => {
                        streams.insert(stream_id, StreamState::ReadAloud { cancellation });
                    }
                    Err(failure) => {
                        let _ = frame_sender.send(json!({
                            "type": "error",
                            "streamId": stream_id,
                            "error": failure.to_wire(),
                        }));
                    }
                }
                return Ok(true);
            }
            if endpoint == EVENT_STREAM_ENDPOINT {
                let ready = state.remote_events.open(&stream_id, frame_sender.clone());
                let client_id = ready
                    .get("clientId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let _ = frame_sender.send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": ready,
                }));
                *event_client = Some(client_id);
                streams.insert(stream_id, StreamState::Events);
                return Ok(true);
            }
            let (opening, live) = opening_frames(state, &endpoint, payload.as_ref());
            let mut failed = false;
            for value in opening {
                if value.get("type").and_then(Value::as_str) == Some("error") {
                    failed = true;
                }
                let _ = frame_sender.send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": value,
                }));
            }
            // A failed stream ends with its failure frame only: the oracle's
            // mux never writes `end` after `error`. A source that ended without
            // a failure ends the stream.
            if failed {
                return Ok(true);
            }
            if matches!(live, Live::Closed) {
                let _ = frame_sender.send(json!({ "type": "end", "streamId": stream_id }));
                return Ok(true);
            }
            let entry = match live {
                Live::Session { session_id, cursor } => StreamState::Session {
                    session_id,
                    cursor,
                    state: false,
                },
                Live::SessionState { session_id } => StreamState::Session {
                    session_id,
                    cursor: 0,
                    state: true,
                },
                Live::Forever => StreamState::Forever,
                Live::Events { .. } => StreamState::Events,
                Live::Closed => return Ok(true),
            };
            streams.insert(stream_id, entry);
            Ok(true)
        }
        ClientFrame::Item { .. } => Ok(true),
        ClientFrame::End { stream_id } | ClientFrame::Cancel { stream_id } => {
            if let Some(StreamState::ReadAloud { cancellation }) = streams.remove(&stream_id) {
                cancellation.cancel();
            }
            Ok(true)
        }
    }
}

/// Opening frames and continuation of one stream endpoint.
fn opening_frames(
    state: &Arc<ServerState>,
    endpoint: &str,
    payload: Option<&Value>,
) -> (Vec<Value>, Live) {
    match endpoint {
        "session/follow" => {
            let session_id = state
                .dispatcher
                .follow_session_id(payload)
                .unwrap_or_default();
            match state.dispatcher.follow_frames(payload) {
                Ok(frames) => {
                    let cursor = frames
                        .first()
                        .and_then(|frame| frame.get("cursor"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    (frames, Live::Session { session_id, cursor })
                }
                Err(failure) => (vec![failure_frame(&failure)], Live::Closed),
            }
        }
        "session/observeState" => {
            let session_id = state
                .dispatcher
                .observe_state_id(payload)
                .unwrap_or_default();
            match state.dispatcher.observe_state_frames(payload) {
                Ok(frames) => (frames, Live::SessionState { session_id }),
                Err(failure) => (vec![failure_frame(&failure)], Live::Closed),
            }
        }
        "session/control" => match state.dispatcher.control_frames(payload) {
            Ok(frames) => (frames, Live::Forever),
            Err(failure) => (vec![failure_frame(&failure)], Live::Closed),
        },
        "session/observeEvent" => {
            let (session_id, cursor) = state
                .dispatcher
                .observe_event_session(payload)
                .unwrap_or_default();
            match state.dispatcher.observe_event_frames(payload) {
                Ok(frames) => (frames, Live::Session { session_id, cursor }),
                Err(failure) => (vec![failure_frame(&failure)], Live::Closed),
            }
        }
        EVENT_STREAM_ENDPOINT => match state.dispatcher.open_stream(endpoint, payload) {
            Ok(()) => (
                Vec::new(),
                Live::Events {
                    client_id: String::new(),
                },
            ),
            Err(failure) => (vec![failure_frame(&failure)], Live::Closed),
        },
        other => (
            vec![failure_frame(&RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            ))],
            Live::Closed,
        ),
    }
}

fn failure_frame(failure: &RpcFailure) -> Value {
    json!({ "type": "error", "error": failure.to_wire() })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fixture_server(auth: WebAuth) -> (tempfile::TempDir, WebServerHandle) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("index.html"),
            "<html><head></head><body>hi</body></html>",
        )
        .expect("index");
        std::fs::write(dir.path().join("asset.txt"), "asset").expect("asset");
        let server = start_server(WebServerConfig::loopback(dir.path(), auth))
            .await
            .expect("server");
        (dir, server)
    }

    #[tokio::test]
    async fn detail_file_route_refuses_missing_parameters_and_head_writes_no_body() {
        let (_dir, server) = fixture_server(WebAuth::Anonymous).await;
        let client = reqwest::Client::new();
        let missing = client
            .get(format!(
                "{}/api/plugin-market/detail-file?document=doc",
                server.url()
            ))
            .send()
            .await
            .expect("detail");
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
        assert_eq!(missing.text().await.expect("body"), "invalid");
        let head = client
            .head(format!(
                "{}/api/plugin-market/detail-file?document=doc&path=img/a.png",
                server.url()
            ))
            .send()
            .await
            .expect("head");
        assert_eq!(head.status(), StatusCode::BAD_REQUEST);
        assert_eq!(head.text().await.expect("body"), "");
    }

    #[tokio::test]
    async fn serves_health_static_and_spa_fallback() {
        let (_dir, server) = fixture_server(WebAuth::Anonymous).await;
        let client = reqwest::Client::new();
        let health: Value = client
            .get(format!("{}/api/health", server.url()))
            .send()
            .await
            .expect("health")
            .json()
            .await
            .expect("json");
        assert_eq!(health["ok"], true);
        let asset = client
            .get(format!("{}/asset.txt", server.url()))
            .send()
            .await
            .expect("asset")
            .text()
            .await
            .expect("text");
        assert_eq!(asset, "asset");
        let spa = client
            .get(format!("{}/deep/link", server.url()))
            .send()
            .await
            .expect("spa")
            .text()
            .await
            .expect("text");
        assert!(spa.contains("hi"));
        server.shutdown().await;
    }

    #[tokio::test]
    async fn enforces_bearer_token() {
        let (_dir, server) = fixture_server(WebAuth::Required("secret".to_owned())).await;
        let client = reqwest::Client::new();
        let envelope = json!({
            "type": "client-request",
            "rpcId": "rpc-1",
            "method": "session/list",
            "payload": { "args": {} },
        })
        .to_string();
        let status = client
            .post(format!("{}/api/session/list", server.url()))
            .body(envelope.clone())
            .send()
            .await
            .expect("request")
            .status();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let status = client
            .post(format!("{}/api/session/list", server.url()))
            .header("authorization", "Bearer secret")
            .body(envelope)
            .send()
            .await
            .expect("request")
            .status();
        assert_eq!(status, StatusCode::OK);
        server.shutdown().await;
    }

    #[test]
    fn resolves_paths_under_the_dist_root_only() {
        let root = Path::new("/dist");
        assert_eq!(
            resolve_under(root, "/assets/app.js"),
            Some(PathBuf::from("/dist/assets/app.js"))
        );
        assert_eq!(resolve_under(root, "/../etc/passwd"), None);
        assert_eq!(resolve_under(root, "/assets/../../etc"), None);
        assert_eq!(resolve_under(root, "/"), Some(PathBuf::from("/dist")));
    }
}
