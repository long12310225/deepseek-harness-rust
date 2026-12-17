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
use crate::boot::{BootRelease, IndexInjection, owner_injections, render_index};
use crate::client_modules::{
    CLIENT_MODULE_MANIFEST, ClientModuleRow, ClientModuleSource, ClientModuleTable,
    ManifestClientModules, PLUGIN_ROUTE, PluginResponse,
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
    body::{Body, Bytes},
    extract::{
        DefaultBodyLimit, Path as AxumPath, Request as AxumRequest, State as AxumState,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use dsh_plugin_detail::{DetailImageOutcome, DetailImageResponse, detail_image_response};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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

/// One product-level recovery document served instead of the client shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPage {
    /// Page title.
    pub title: String,
    /// Operator-facing diagnostic.
    pub message: String,
    /// Optional repair command shown verbatim.
    pub command: Option<String>,
}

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
    /// Plugin-manager namespace the `pluginManager` methods serve.
    pub plugin_manager: crate::plugin_manager::PluginManagerApi,
    /// Plugin-inventory projection the `pluginInventory` method serves.
    pub plugin_inventory: crate::plugin_inventory::PluginInventoryApi,
    /// Registry probe the `pluginRegistryProbe` method serves.
    pub plugin_registry_probe: crate::plugin_registry_probe::PluginRegistryProbeApi,
    /// Command namespace the `commands` methods serve.
    pub commands: crate::commands::CommandsApi,
    /// Skill catalog the `skills/list` method serves.
    pub skills: crate::skills::SkillsApi,
    /// Session read-status service the `sessionStatus` methods serve.
    pub session_status: crate::session_status::SessionStatusApi,
    /// Shipped agent-preset patch directory for `agentPresets/read`.
    pub agent_preset_dir: Option<std::path::PathBuf>,
    /// Host-private file carrying the default model selection.
    pub default_model_path: Option<std::path::PathBuf>,
    /// Probe for the DeepSeek account route's signed-in state.
    pub account_probe: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Loopback port of the sidecar's plugin HTTP route server.
    pub plugin_http_port: Option<u16>,
    /// Host-wide schedule namespace.
    pub schedule: crate::schedule_api::ScheduleApi,
    /// Terminal roster/PTY namespace.
    pub terminal: crate::terminal_api::TerminalApi,
    /// Read-aloud namespace the `readAloud` methods serve.
    pub read_aloud: crate::read_aloud::ReadAloudApi,
    /// Directory-picker namespace the `directoryPicker` methods serve.
    pub directory_picker: crate::directory_picker::DirectoryPickerApi,
    /// File-reference namespace the `fileReferences` method serves.
    pub file_references: crate::file_references::FileReferencesApi,
    /// File-upload namespace the `fileUploads` method serves.
    pub file_uploads: crate::file_uploads::FileUploadsApi,
    /// Workspace namespace the `workspace` methods and stream serve.
    pub workspace: crate::workspace::WorkspaceApi,
    /// `workspaceFiles` text/listing namespace.
    pub workspace_files: crate::workspace_files::WorkspaceFilesApi,
    /// Recovery document served at the document route instead of the shell.
    pub recovery: Option<RecoveryPage>,
    /// Credential namespace the `credentials` namespace serves.
    pub credentials: crate::credentials::CredentialsApi,
    /// Account namespace and the loopback `/oauth/callback` route.
    pub account: crate::account_api::AccountApi,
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
    /// Structured index rows plugins contributed (the sidecar's
    /// `webserver/index-inject` table).
    pub index_injections: Vec<IndexInjection>,
    /// Last-chance dispatcher for Remote namespaces the sidecar provides.
    pub remote_fallback: Option<Arc<dyn crate::rpc::RemoteFallback>>,
    /// Last-chance stream source for Remote streams the sidecar provides.
    pub remote_streams: Option<Arc<dyn crate::rpc::RemoteStreams>>,
    /// Runtime client release commit, when the Host learned it from the client build.
    pub release_commit: Option<String>,
    /// Official client-modules `/plugins` assets, when the sidecar provides them.
    pub client_assets: Option<Arc<dyn crate::ClientAssetSource>>,
    /// Live structured index rows from the sidecar.
    pub index_injection_source: Option<Arc<dyn IndexInjectionSource>>,
    /// Live boot-graph revision from the sidecar.
    pub boot_revision_source: Option<Arc<dyn BootRevisionSource>>,
    /// Newest content Session to reopen before the client bundle runs.
    pub resume_session_id: Option<String>,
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
            .field("directory_picker", &self.directory_picker)
            .field("file_references", &self.file_references)
            .field("file_uploads", &self.file_uploads)
            .field("workspace", &self.workspace)
            .field("workspace_files", &self.workspace_files)
            .field("recovery", &self.recovery)
            .field("credentials", &self.credentials)
            .field("uploads", &self.uploads.is_some())
            .field("workspace_bytes", &self.workspace_bytes.is_some())
            .field("media_files", &self.media_files.is_some())
            .field("media_max_bytes", &self.media_max_bytes)
            .field("client_modules", &self.client_modules.is_some())
            .field("index_injections", &self.index_injections.len())
            .field("remote_fallback", &self.remote_fallback.is_some())
            .field("remote_streams", &self.remote_streams.is_some())
            .field("release_commit", &self.release_commit.is_some())
            .field("client_assets", &self.client_assets.is_some())
            .field(
                "index_injection_source",
                &self.index_injection_source.is_some(),
            )
            .field("boot_revision_source", &self.boot_revision_source.is_some())
            .field("resume_session_id", &self.resume_session_id.is_some())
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
            plugin_manager: crate::plugin_manager::PluginManagerApi::unavailable(),
            plugin_inventory: crate::plugin_inventory::PluginInventoryApi::unavailable(),
            plugin_registry_probe: crate::plugin_registry_probe::PluginRegistryProbeApi::disabled(),
            commands: crate::commands::CommandsApi::unavailable(),
            skills: crate::skills::SkillsApi::unavailable(),
            session_status: crate::session_status::SessionStatusApi::new(),
            agent_preset_dir: None,
            default_model_path: None,
            account_probe: None,
            schedule: crate::schedule_api::ScheduleApi::unavailable(),
            terminal: crate::terminal_api::TerminalApi::new(),
            read_aloud: crate::read_aloud::ReadAloudApi::unavailable(),
            directory_picker: crate::directory_picker::DirectoryPickerApi::unavailable(),
            file_references: crate::file_references::FileReferencesApi::unavailable(),
            file_uploads: crate::file_uploads::FileUploadsApi::unavailable(),
            workspace: crate::workspace::WorkspaceApi::unavailable(),
            workspace_files: crate::workspace_files::WorkspaceFilesApi::unavailable(),
            recovery: None,
            credentials: crate::credentials::CredentialsApi::unavailable(),
            account: crate::account_api::AccountApi::unavailable(),
            uploads: None,
            workspace_bytes: None,
            media_files: None,
            media_max_bytes: crate::upload::DEFAULT_MAX_IMAGE_BYTES,
            plugin_http_port: None,
            client_modules: None,
            index_injections: Vec::new(),
            remote_fallback: None,
            remote_streams: None,
            release_commit: None,
            client_assets: None,
            index_injection_source: None,
            boot_revision_source: None,
            resume_session_id: None,
        }
    }

    /// Use the official client-modules service for `/plugins` assets.
    #[must_use]
    pub fn with_client_assets(mut self, assets: Arc<dyn crate::ClientAssetSource>) -> Self {
        self.client_assets = Some(assets);
        self
    }

    /// Fetch live structured index rows from the sidecar.
    #[must_use]
    pub fn with_index_injection_source(mut self, source: Arc<dyn IndexInjectionSource>) -> Self {
        self.index_injection_source = Some(source);
        self
    }

    /// Fetch the live boot-graph revision from the sidecar.
    #[must_use]
    pub fn with_boot_revision_source(mut self, source: Arc<dyn BootRevisionSource>) -> Self {
        self.boot_revision_source = Some(source);
        self
    }

    /// Set the runtime client release commit for the boot graph.
    #[must_use]
    pub fn with_release_commit(mut self, commit: impl Into<String>) -> Self {
        self.release_commit = Some(commit.into());
        self
    }

    /// Route undeclared Remote namespaces to the sidecar gateway.
    #[must_use]
    pub fn with_remote_fallback(mut self, fallback: Arc<dyn crate::rpc::RemoteFallback>) -> Self {
        self.remote_fallback = Some(fallback);
        self
    }

    /// Route undeclared stream endpoints to the sidecar gateway.
    #[must_use]
    pub fn with_remote_streams(mut self, streams: Arc<dyn crate::rpc::RemoteStreams>) -> Self {
        self.remote_streams = Some(streams);
        self
    }

    /// Include the sidecar's structured index rows in the served document.
    #[must_use]
    pub fn with_index_injections(mut self, rows: Vec<IndexInjection>) -> Self {
        self.index_injections = rows;
        self
    }

    /// Proxy plugin-registered HTTP routes to the sidecar's loopback server.
    #[must_use]
    pub fn with_plugin_http_port(mut self, port: u16) -> Self {
        self.plugin_http_port = Some(port);
        self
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

    /// Mount the `account` namespace and its browser callback route.
    #[must_use]
    pub fn with_account(mut self, account: crate::account_api::AccountApi) -> Self {
        self.account = account;
        self
    }

    /// Serve the `pluginMarket` namespace over one market service.
    #[must_use]
    pub fn with_market(mut self, market: MarketApi) -> Self {
        self.market = market;
        self
    }

    /// Serve the `pluginManager` namespace over one bundle source.
    #[must_use]
    pub fn with_plugin_manager(
        mut self,
        plugin_manager: crate::plugin_manager::PluginManagerApi,
    ) -> Self {
        self.plugin_manager = plugin_manager;
        self
    }

    /// Serve the `readAloud` namespace over one controller.
    #[must_use]
    pub fn with_read_aloud(mut self, read_aloud: crate::read_aloud::ReadAloudApi) -> Self {
        self.read_aloud = read_aloud;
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

    /// Persist the default model selection in one host-private file.
    #[must_use]
    pub fn with_default_model_path(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.default_model_path = Some(path.into());
        self
    }

    /// Probe whether the DeepSeek account route is signed in.
    #[must_use]
    pub fn with_account_probe(mut self, probe: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        self.account_probe = Some(probe);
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

    /// Mount the `workspaceFiles` text/listing namespace.
    #[must_use]
    pub fn with_workspace_files(
        mut self,
        workspace_files: crate::workspace_files::WorkspaceFilesApi,
    ) -> Self {
        self.workspace_files = workspace_files;
        self
    }

    /// Serve a recovery document instead of the client shell.
    #[must_use]
    pub fn with_recovery(mut self, recovery: RecoveryPage) -> Self {
        self.recovery = Some(recovery);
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

/// The live client-module table and the source it was built from.
///
/// The table used to be fixed at startup, so a plugin installed while the app
/// ran needed a full host restart. Product plugins install client modules at
/// runtime; rebuilding when the source's row fingerprint changes lets a page
/// reload pick them up.
struct ClientModules {
    source: Option<Arc<dyn ClientModuleSource>>,
    release: Option<BootRelease>,
    cached: Mutex<CachedClientModules>,
}

struct CachedClientModules {
    fingerprint: u64,
    table: Arc<ClientModuleTable>,
    rows: Vec<ClientModuleRow>,
}

impl ClientModules {
    fn new(
        source: Option<Arc<dyn ClientModuleSource>>,
        release: Option<BootRelease>,
        table: Arc<ClientModuleTable>,
        fingerprint: u64,
        rows: Vec<ClientModuleRow>,
    ) -> Self {
        Self {
            source,
            release,
            cached: Mutex::new(CachedClientModules {
                fingerprint,
                table,
                rows,
            }),
        }
    }

    /// The current table, rebuilt when the source's rows changed.
    fn current(&self) -> Arc<ClientModuleTable> {
        let Some(source) = &self.source else {
            return self.cached.lock().expect("client modules").table.clone();
        };
        let rows = match source.rows() {
            Ok(rows) => rows,
            Err(_) => return self.cached.lock().expect("client modules").table.clone(),
        };
        let fingerprint = client_module_fingerprint(&rows);
        let mut cached = self.cached.lock().expect("client modules");
        if cached.fingerprint == fingerprint {
            return cached.table.clone();
        }
        // The sidecar's live client-module scan can transiently omit an
        // already-booted module (for example the lazy terminal body). Treat the
        // cached rows as a floor: source rows win by id, but a booted module is
        // not dropped by a later scan.
        let mut merged = rows;
        let known = merged
            .iter()
            .map(|row| row.id.clone())
            .collect::<std::collections::HashSet<_>>();
        for row in &cached.rows {
            if !known.contains(&row.id) {
                merged.push(row.clone());
            }
        }
        match ClientModuleTable::build(self.release.clone(), merged.clone()) {
            Ok(table) => {
                let table = Arc::new(table);
                *cached = CachedClientModules {
                    fingerprint,
                    table: Arc::clone(&table),
                    rows: merged,
                };
                table
            }
            Err(_) => cached.table.clone(),
        }
    }
}

impl std::fmt::Debug for ClientModules {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let revision = self
            .cached
            .lock()
            .ok()
            .map(|cached| cached.table.graph().rev.clone());
        formatter
            .debug_struct("ClientModules")
            .field("source", &self.source.is_some())
            .field("cached", &revision)
            .finish()
    }
}

/// A stable fingerprint over every field that changes the boot graph.
fn client_module_fingerprint(rows: &[ClientModuleRow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    rows.len().hash(&mut hasher);
    for row in rows {
        row.id.hash(&mut hasher);
        row.bundle.hash(&mut hasher);
        row.rev.hash(&mut hasher);
        row.inject.hash(&mut hasher);
        row.external.hash(&mut hasher);
        row.immediately.hash(&mut hasher);
        format!("{:?}", row.isolation).hash(&mut hasher);
        row.assets.hash(&mut hasher);
    }
    hasher.finish()
}

/// Async source for the sidecar's structured index rows.
#[async_trait::async_trait]
pub trait IndexInjectionSource: Send + Sync + std::fmt::Debug {
    /// The current `webserver/index-inject` rows.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the sidecar transport fails.
    async fn rows(&self) -> Result<Vec<IndexInjection>, String>;
}

/// Async source for the sidecar's boot-graph revision.
#[async_trait::async_trait]
pub trait BootRevisionSource: Send + Sync + std::fmt::Debug {
    /// The official client-modules graph revision.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the sidecar transport fails.
    async fn rev(&self) -> Result<String, String>;
}

/// Shared state every handler reads.
pub struct ServerState {
    auth: WebAuth,
    launch: Option<LaunchAuth>,
    dispatcher: Dispatcher,
    events: Arc<crate::mux::EventHub>,
    remote_events: Arc<RemoteEvents>,
    remote_streams: Option<Arc<dyn crate::rpc::RemoteStreams>>,
    client_modules: ClientModules,
    client_assets: Option<Arc<dyn crate::ClientAssetSource>>,
    index_injection_source: Option<Arc<dyn IndexInjectionSource>>,
    boot_revision_source: Option<Arc<dyn BootRevisionSource>>,
    index_injections: Vec<IndexInjection>,
    resume_session_id: Option<String>,
    plugin_http_port: Option<u16>,
    static_dir: PathBuf,
    recovery: Option<RecoveryPage>,
    account: crate::account_api::AccountApi,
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
            .field("client_modules", &self.client_modules)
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
    let mut config = config;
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
    config.resume_session_id = recent_content_session(sessions.as_ref());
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
    let mut dispatcher = Dispatcher::new(sessions, config.settings.clone())
        .with_market(config.market.clone())
        .with_plugin_manager(config.plugin_manager.clone())
        .with_plugin_inventory(config.plugin_inventory.clone())
        .with_plugin_registry_probe(config.plugin_registry_probe.clone())
        .with_commands(config.commands.clone())
        .with_skills(config.skills.clone())
        .with_session_status(config.session_status.clone())
        .with_read_aloud(config.read_aloud.clone())
        .with_directory_picker(config.directory_picker.clone())
        .with_file_references(config.file_references.clone())
        .with_file_uploads(config.file_uploads.clone())
        .with_workspace(config.workspace.clone())
        .with_workspace_files(config.workspace_files.clone())
        .with_credentials(config.credentials.clone())
        .with_account(config.account.clone());
    if let Some(fallback) = config.remote_fallback.clone() {
        dispatcher = dispatcher.with_remote_fallback(fallback);
    }
    if let Some(dir) = config.agent_preset_dir.clone() {
        dispatcher = dispatcher.with_agent_preset_dir(dir);
    }
    if let Some(path) = config.default_model_path.clone() {
        dispatcher = dispatcher.with_default_model_path(path);
    }
    if let Some(probe) = config.account_probe.clone() {
        dispatcher = dispatcher.with_account_probe(probe);
    }
    dispatcher = dispatcher
        .with_schedule(config.schedule.clone())
        .with_terminal(config.terminal.clone());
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
        remote_streams: config.remote_streams.clone(),
        client_modules,
        client_assets: config.client_assets.clone(),
        index_injection_source: config.index_injection_source.clone(),
        boot_revision_source: config.boot_revision_source.clone(),
        index_injections: config.index_injections,
        resume_session_id: config.resume_session_id,
        plugin_http_port: config.plugin_http_port,
        static_dir: config.static_dir,
        recovery: config.recovery,
        account: config.account.clone(),
        uploads: config.uploads.clone(),
        media_files: config.media_files.clone(),
        media_max_bytes: config.media_max_bytes,
        shutdown: shutdown.clone(),
    });
    {
        let mut status_events = events.subscribe();
        let status_remote = Arc::clone(&remote_events);
        let status_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let mut running = std::collections::HashSet::new();
            loop {
                tokio::select! {
                    () = status_shutdown.cancelled() => break,
                    notice = status_events.recv() => {
                        let Ok(notice) = notice else { break };
                        match notice.event.event_type.as_str() {
                            "turn/start" => {
                                running.insert(notice.session_id.clone());
                                status_remote.emit(
                                    "api-session/status",
                                    vec![json!(notice.session_id), json!(true)],
                                );
                            }
                            "turn/end" => {
                                running.remove(&notice.session_id);
                                status_remote.emit(
                                    "api-session/status",
                                    vec![json!(notice.session_id), json!(false)],
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
    }
    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/boot-revision", get(boot_revision))
        .route("/api/remote.mux", get(ws))
        .route(CONNECT_PATH, get(connect))
        .route(dsh_account::CALLBACK_PATH, any(account_callback))
        .route(
            crate::upload::FILE_UPLOAD_PATH,
            any(upload).layer(DefaultBodyLimit::disable()),
        )
        .route(crate::media::MEDIA_FILE_PATH, any(media_file))
        .route(DETAIL_FILE_PATH, any(detail_file))
        .route(
            crate::plugin_manager::PLUGIN_MANAGER_DETAIL_FILE_PATH,
            any(plugin_manager_detail_file),
        )
        .route("/dsh-market", any(plugin_http_proxy))
        .route("/dsh-market/{*rest}", any(plugin_http_proxy))
        .route("/api/dsh-context", any(plugin_http_proxy))
        .route("/api/dsh-context/{*rest}", any(plugin_http_proxy))
        .route("/api/{namespace}/{method}", any(rpc_or_plugin))
        .route("/", any(plugin_or_client))
        .route("/{*rest}", any(plugin_or_client))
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

/// The current client-module boot revision, for a page that wants to notice a
/// plugin install without a host restart.
async fn boot_revision(AxumState(state): AxumState<Arc<ServerState>>) -> axum::Json<Value> {
    let modules = state.client_modules.current();
    if !modules.graph().entries.is_empty() {
        return axum::Json(json!({ "rev": modules.graph().rev }));
    }
    if let Some(source) = &state.boot_revision_source
        && let Ok(rev) = source.rev().await
    {
        return axum::Json(json!({ "rev": rev }));
    }
    if let Some(rev) = state.index_injections.iter().find_map(|row| match row {
        IndexInjection::Global { name, value } if name == crate::BOOT_GLOBAL => {
            value.get("rev").and_then(Value::as_str).map(str::to_owned)
        }
        _ => None,
    }) {
        return axum::Json(json!({ "rev": rev }));
    }
    axum::Json(json!({ "rev": modules.graph().rev }))
}

/// Compose the boot graph and the plugin routes from the configured source.
///
/// The default source is `client-modules.json` beside the served document; an
/// absent manifest publishes the empty graph, and the registration facade rows
/// still precede it (the oracle always injects them).
fn resolve_client_modules(config: &WebServerConfig) -> Result<ClientModules, String> {
    let release = Some(BootRelease {
        version: config.release.clone(),
        // The oracle's client build fixes its source commit into the Host
        // artifact; the Rust build records the same value at compile time.
        commit: config
            .release_commit
            .clone()
            .or_else(|| option_env!("DSH_CLIENT_COMMIT_HASH").map(ToOwned::to_owned)),
    });
    let (source, rows) = match &config.client_modules {
        Some(source) => (Some(Arc::clone(source)), source.rows()?),
        None => {
            let manifest = config.static_dir.join(CLIENT_MODULE_MANIFEST);
            if manifest.is_file() {
                (None, ManifestClientModules::new(&manifest).rows()?)
            } else {
                (None, Vec::new())
            }
        }
    };
    let fingerprint = client_module_fingerprint(&rows);
    let table = Arc::new(ClientModuleTable::build(release.clone(), rows.clone())?);
    Ok(ClientModules::new(
        source,
        release,
        table,
        fingerprint,
        rows,
    ))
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

/// The two-segment `/api/...` route: RPC methods stay POST-only, while plugin
/// HTTP routes (for example `GET /api/skill-center/list`) fall through to the
/// sidecar's plugin route table.
async fn rpc_or_plugin(
    AxumState(state): AxumState<Arc<ServerState>>,
    AxumPath((namespace, method)): AxumPath<(String, String)>,
    request: AxumRequest,
) -> Response {
    let endpoint = format!("{namespace}/{method}");
    if crate::rpc::find_method(&endpoint).is_some() {
        if request.method() != axum::http::Method::POST {
            return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response();
        }
        let (parts, body) = request.into_parts();
        let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        return rpc(
            AxumState(state),
            AxumPath((namespace, method)),
            parts.headers,
            parts.uri,
            body,
        )
        .await;
    }
    if state.plugin_http_port.is_some() && request.method() != axum::http::Method::POST {
        return plugin_http_proxy(AxumState(state), request).await;
    }
    if request.method() == axum::http::Method::POST {
        let (parts, body) = request.into_parts();
        let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if state.plugin_http_port.is_some() {
            // Connection Fetch routes (for example `/api/dsh-im/weixin`) own
            // custom request bodies, not the Remote `{ args }` envelope, so the
            // plugin table is tried before the RPC dispatcher. Only its exact
            // no-route 404 falls back to RPC.
            let forwarded = AxumRequest::from_parts(parts.clone(), Body::from(body.clone()));
            let response = plugin_http_proxy(AxumState(Arc::clone(&state)), forwarded).await;
            let (no_route, response) = no_plugin_route(response).await;
            if !no_route {
                return response;
            }
        }
        return rpc(
            AxumState(state),
            AxumPath((namespace, method)),
            parts.headers,
            parts.uri,
            body,
        )
        .await;
    }
    if state.plugin_http_port.is_some() {
        return plugin_http_proxy(AxumState(state), request).await;
    }
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

/// Recognize the sidecar route table's exact no-route answer.
///
/// A plugin route may itself answer 404; only this body means no route owns
/// the path and the request should continue to the RPC dispatcher.
async fn no_plugin_route(response: Response) -> (bool, Response) {
    if response.status() != StatusCode::NOT_FOUND {
        return (false, response);
    }
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    if !json {
        return (false, response);
    }
    let (parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return (false, Response::from_parts(parts, Body::empty()));
    };
    let no_route = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(Value::as_str)
                .map(|error| error == "no plugin route owns this path")
        })
        .unwrap_or(false);
    (no_route, Response::from_parts(parts, Body::from(bytes)))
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

async fn plugin_manager_detail_file(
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
    let cache = "no-store";
    let answer = match (
        detail_query_param(query, "bundle"),
        detail_query_param(query, "document"),
        detail_query_param(query, "path"),
    ) {
        (Some(bundle), Some(document), Some(path)) => match state
            .dispatcher
            .plugin_manager()
            .detail_image(&bundle, &document, &path)
            .await
        {
            Ok(Some(image)) => detail_image_response(DetailImageOutcome::Image(&image), cache),
            Ok(None) => detail_image_response(DetailImageOutcome::Missing, cache),
            Err(error) => detail_image_response(DetailImageOutcome::Failure(error.reason), cache),
        },
        _ => detail_image_response(
            DetailImageOutcome::Failure(dsh_plugin_detail::DetailFailureReason::Invalid),
            cache,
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

/// Proxy one plugin-registered HTTP route to the sidecar's loopback server.
async fn plugin_http_proxy(
    AxumState(state): AxumState<Arc<ServerState>>,
    request: AxumRequest,
) -> Response {
    let Some(port) = state.plugin_http_port else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            r#"{"error":"plugin HTTP routes are unavailable: no plugin web server is mounted"}"#,
        )
            .into_response();
    };
    let (parts, body) = request.into_parts();
    if let Err(response) = admit_index(
        &state,
        &parts.headers,
        parts.method.as_str(),
        parts.uri.path(),
        parts.uri.query().unwrap_or_default(),
    ) {
        return write_auth_response(response);
    }
    let Ok(bytes) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            r#"{"error":"plugin route request body is too large"}"#,
        )
            .into_response();
    };
    let target = format!(
        "http://127.0.0.1:{port}{}",
        parts
            .uri
            .path_and_query()
            .map_or("/", |query| query.as_str())
    );
    let mut builder = reqwest::Client::new()
        .request(parts.method.clone(), &target)
        .body(bytes);
    for (name, value) in &parts.headers {
        if name == header::HOST
            || name == header::COOKIE
            || name == header::CONTENT_LENGTH
            || name == header::CONNECTION
            || name == header::TRANSFER_ENCODING
        {
            // The Rust host already authenticated the browser request. The
            // plugin route table never reads the browser's `dsh-auth-*`
            // cookies, and forwarding a large accumulated cookie jar would
            // make the sidecar answer 431 for every plugin route.
            continue;
        }
        builder = builder.header(name, value);
    }
    // The plugin's same-origin fence reads Host; keep the browser's authority.
    if let Some(host) = parts.headers.get(header::HOST) {
        builder = builder.header(header::HOST, host);
    }
    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
                json!({ "error": format!("plugin route proxy failed: {error}") }).to_string(),
            )
                .into_response();
        }
    };
    let status = response.status();
    let mut builder = Response::builder().status(status);
    for (name, value) in response.headers() {
        if name == header::CONTENT_LENGTH
            || name == header::CONNECTION
            || name == header::TRANSFER_ENCODING
        {
            continue;
        }
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from_stream(response.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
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

/// Answer the Platform browser callback on `/oauth/callback`.
///
/// The route is intentionally unauthenticated: the external browser arrives
/// from another origin and the account service validates the PKCE `state`.
async fn account_callback(
    AxumState(state): AxumState<Arc<ServerState>>,
    method: axum::http::Method,
    uri: Uri,
) -> Response {
    let reply = state
        .account
        .handle_callback(method.as_str(), &uri.to_string())
        .await;
    if reply.status == dsh_account::NOT_HANDLED {
        return NOT_FOUND.into_response();
    }
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = Response::builder().status(status);
    for (name, value) in &reply.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(axum::body::Body::from(reply.body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The dist root has no such asset.
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

/// Serve one client asset, or the injected index for every non-file path.
/// Serve a static client asset, or proxy any other path to the sidecar's
/// plugin route table.
///
/// Plugin routes are arbitrary paths registered through the sidecar's
/// `webServer` (for example `/dsh-windows-mcp/state`). The Rust host owns the
/// browser-facing listener, so it must forward those paths to the sidecar
/// rather than falling through to the SPA document.
async fn plugin_or_client(
    AxumState(state): AxumState<Arc<ServerState>>,
    request: AxumRequest,
) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let method = parts.method.clone();
    let uri = parts.uri.clone();
    // `/plugins/<id>/...` is both the client-module namespace and a common
    // plugin web-server namespace (the memory plugin uses
    // `/plugins/lingshu/meta`). The official host serves both from one router;
    // here the sidecar owns plugin routes, so try it first and fall back to the
    // client-module assets only when it has no route.
    if path.starts_with("/plugins/") && state.plugin_http_port.is_some() {
        // Client modules and plugin web routes share `/plugins`. Ask the
        // client-module asset source first; only a 404 means the sidecar owns
        // the path (for example the memory plugin's `/plugins/lingshu/meta`).
        let client = client_asset(
            AxumState(Arc::clone(&state)),
            parts.headers.clone(),
            method.clone(),
            uri.clone(),
        )
        .await;
        if client.status() != StatusCode::NOT_FOUND {
            return client;
        }
        return plugin_http_proxy(AxumState(state), AxumRequest::from_parts(parts, body)).await;
    }
    if is_client_asset_path(&state, &path) {
        return client_asset(
            AxumState(Arc::clone(&state)),
            parts.headers,
            parts.method,
            parts.uri,
        )
        .await;
    }
    if state.plugin_http_port.is_none() {
        // Preserve the shell's original fallback when no sidecar route table is
        // mounted: `/api/...` is a 404, other extensionless paths serve the SPA.
        return client_asset(
            AxumState(Arc::clone(&state)),
            parts.headers,
            parts.method,
            parts.uri,
        )
        .await;
    }
    let headers = parts.headers.clone();
    let response = plugin_http_proxy(
        AxumState(Arc::clone(&state)),
        AxumRequest::from_parts(parts, body),
    )
    .await;
    if response.status() == StatusCode::NOT_FOUND
        && matches!(method, axum::http::Method::GET | axum::http::Method::HEAD)
        && !has_extension(&path)
        && !path.starts_with("/api/")
        && !path.starts_with("/dsh-")
    {
        return client_asset(AxumState(state), headers, method, uri).await;
    }
    response
}

fn is_client_asset_path(state: &ServerState, path: &str) -> bool {
    path == "/"
        || path == "/index.html"
        || path.starts_with("/plugins/")
        || path.starts_with("/assets/")
        || resolve_under(&state.static_dir, path).is_some_and(|target| target.is_file())
}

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
        let if_none_match = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|value| value.to_str().ok());
        let modules = state.client_modules.current();
        let answer = modules.respond_with_stale_bootstrap(
            method.as_str(),
            path,
            uri.query(),
            if_none_match,
            state.client_assets.is_some(),
        );
        if answer.status != 404 {
            return write_plugin_response(answer);
        }
        if let Some(source) = &state.client_assets {
            let url = uri
                .path_and_query()
                .map_or_else(|| path.to_owned(), |query| query.as_str().to_owned());
            if let Ok(Some(asset)) = source.asset(method.as_str(), &url, if_none_match).await {
                return write_client_asset(asset);
            }
        }
        return NOT_FOUND.into_response();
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
        if let Some(recovery) = &state.recovery {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                render_recovery(recovery),
            )
                .into_response();
        }
        return match std::fs::read_to_string(state.static_dir.join("index.html")) {
            Ok(html) => {
                let modules = state.client_modules.current();
                let mut rows = match &state.index_injection_source {
                    Some(source) => {
                        let rows = source
                            .rows()
                            .await
                            .unwrap_or_else(|_| state.index_injections.clone());
                        merge_bridge_index_rows(
                            rows,
                            owner_injections(modules.graph()),
                            !modules.graph().entries.is_empty(),
                        )
                    }
                    None => state.index_injections.clone(),
                };
                if let Some(session_id) = &state.resume_session_id {
                    rows.insert(0, resume_session_script(session_id));
                }
                if state.index_injection_source.is_none() && !rows.iter().any(is_boot_global) {
                    rows.extend(owner_injections(modules.graph()));
                }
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

/// Write one official client-module asset response.
fn write_client_asset(asset: crate::ClientAsset) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(asset.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    for (name, value) in &asset.headers {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            header::HeaderValue::from_str(value),
        ) {
            builder = builder.header(name, value);
        }
    }
    builder
        .body(axum::body::Body::from(asset.body))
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
        running: std::sync::atomic::AtomicBool,
    },
    /// The forwarded-event generation.
    Events,
    /// A read-aloud stream driven by its own task.
    ReadAloud {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// A Workspace follow stream driven by its own task.
    Workspace {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// A workspace-file watch stream driven by its own task.
    WorkspaceFiles {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The Host-wide Session control projection stream.
    SessionControl {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: tokio_util::sync::CancellationToken,
    },
    /// A Session projection stream driven by its own task.
    SessionProjections {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// A constant analytics-policy stream.
    ProductAnalytics {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// A Session read-status stream driven by its own task.
    SessionStatus {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The owner remote-access stream.
    RemoteAccess {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The empty background-job list stream.
    Jobs {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The terminal roster stream.
    TerminalWatch {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The terminal retention keep-alive stream.
    TerminalRetain {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// A bidirectional terminal attachment driven by its own task.
    TerminalAttach {
        /// Client uplink commands for the attachment.
        uplink: tokio::sync::mpsc::UnboundedSender<Value>,
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The signed-out account watch stream.
    AccountWatch {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The account expiry watch stream.
    AccountExpiry {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The empty MCP server watch stream.
    McpManager {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The constant tool-result availability stream.
    ToolResults {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// The empty connector-account watch stream.
    ConnectorAccounts {
        /// Cancels the producing task when the stream or socket ends.
        cancellation: CancellationToken,
    },
    /// A plugin Remote stream driven by the sidecar bridge.
    Plugin {
        /// Cancels the sidecar stream when the socket ends.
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
                            let StreamState::Session {
                                session_id,
                                cursor,
                                state: emit_state,
                                running,
                            } = stream
                            else {
                                continue;
                            };
                            if session_id != &notice.session_id
                                || notice.event.seq.get() < *cursor
                            {
                                continue;
                            }
                            let frame = if *emit_state {
                                match notice.event.event_type.as_str() {
                                    "turn/start" => running.store(
                                        true,
                                        std::sync::atomic::Ordering::Relaxed,
                                    ),
                                    "turn/end" => running.store(
                                        false,
                                        std::sync::atomic::Ordering::Relaxed,
                                    ),
                                    _ => {}
                                }
                                session_state(
                                    i64::try_from(notice.event.seq.get()).unwrap_or(i64::MAX),
                                    running.load(std::sync::atomic::Ordering::Relaxed),
                                    &[],
                                    None,
                                )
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
        match stream {
            StreamState::ReadAloud { cancellation }
            | StreamState::Workspace { cancellation }
            | StreamState::Plugin { cancellation }
            | StreamState::TerminalAttach { cancellation, .. } => cancellation.cancel(),
            _ => {}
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
            if endpoint == "pluginEvents/follow" && state.remote_streams.is_some() {
                let value = json!({
                    "type": "baseline",
                    "graph": state.client_modules.current().graph().to_wire(),
                });
                let _ = frame_sender.send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": value,
                }));
                streams.insert(
                    stream_id,
                    StreamState::Plugin {
                        cancellation: tokio_util::sync::CancellationToken::new(),
                    },
                );
                return Ok(true);
            }
            let plugin_stream =
                crate::rpc::find_method(&endpoint).is_none() && state.remote_streams.is_some();
            if !plugin_stream
                && let Err(failure) = state.dispatcher.open_stream(&endpoint, payload.as_ref())
            {
                let _ = frame_sender.send(json!({
                    "type": "error",
                    "streamId": stream_id,
                    "error": failure.to_wire(),
                }));
                return Ok(true);
            }
            if plugin_stream {
                let Some(remote) = &state.remote_streams else {
                    return Ok(true);
                };
                let Some((namespace, method)) = endpoint.split_once('/') else {
                    let _ = frame_sender.send(json!({
                        "type": "error",
                        "streamId": stream_id,
                        "error": RpcFailure::gateway(
                            "gateway/invocation-unavailable",
                            &endpoint,
                            "no active Remote method exports this endpoint",
                        ).to_wire(),
                    }));
                    return Ok(true);
                };
                let args = match crate::rpc::decode_payload(payload.as_ref()) {
                    Ok(args) => Value::Object(args),
                    Err(failure) => {
                        let _ = frame_sender.send(json!({
                            "type": "error",
                            "streamId": stream_id,
                            "error": failure.to_wire(),
                        }));
                        return Ok(true);
                    }
                };
                match remote.open(&stream_id, namespace, method, &args, frame_sender.clone()) {
                    Ok(cancellation) => {
                        streams.insert(stream_id, StreamState::Plugin { cancellation });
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
            if endpoint == "workspace/follow" {
                match state
                    .dispatcher
                    .workspace()
                    .open_follow(&stream_id, frame_sender)
                {
                    Ok(cancellation) => {
                        streams.insert(stream_id, StreamState::Workspace { cancellation });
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
            if endpoint == "session/control" {
                match state.dispatcher.open_control(&stream_id, frame_sender) {
                    Ok(cancellation) => {
                        streams.insert(stream_id, StreamState::SessionControl { cancellation });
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
            if endpoint == "userQuestions/attachWait" {
                if let Some(remote) = &state.remote_streams {
                    let args = match crate::rpc::decode_payload(payload.as_ref()) {
                        Ok(args) => Value::Object(args),
                        Err(failure) => {
                            let _ = frame_sender.send(json!({
                                "type": "error",
                                "streamId": stream_id,
                                "error": failure.to_wire(),
                            }));
                            return Ok(true);
                        }
                    };
                    match remote.open(
                        &stream_id,
                        "userQuestions",
                        "attachWait",
                        &args,
                        frame_sender.clone(),
                    ) {
                        Ok(cancellation) => {
                            streams.insert(stream_id, StreamState::Plugin { cancellation });
                        }
                        Err(failure) => {
                            let _ = frame_sender.send(json!({
                                "type": "error",
                                "streamId": stream_id,
                                "error": failure.to_wire(),
                            }));
                        }
                    }
                } else {
                    let _ = frame_sender.send(json!({
                        "type": "end",
                        "streamId": stream_id,
                    }));
                }
                return Ok(true);
            }
            if endpoint == "connectorAccounts/watch" {
                if let Some(remote) = &state.remote_streams {
                    let args = match crate::rpc::decode_payload(payload.as_ref()) {
                        Ok(args) => Value::Object(args),
                        Err(failure) => {
                            let _ = frame_sender.send(json!({
                                "type": "error",
                                "streamId": stream_id,
                                "error": failure.to_wire(),
                            }));
                            return Ok(true);
                        }
                    };
                    match remote.open(
                        &stream_id,
                        "connectorAccounts",
                        "watch",
                        &args,
                        frame_sender.clone(),
                    ) {
                        Ok(cancellation) => {
                            streams.insert(stream_id, StreamState::Plugin { cancellation });
                        }
                        Err(failure) => {
                            let _ = frame_sender.send(json!({
                                "type": "error",
                                "streamId": stream_id,
                                "error": failure.to_wire(),
                            }));
                        }
                    }
                } else {
                    let cancellation = crate::unavailable_remotes::UnavailableRemotesApi
                        .open_connector_watch(&stream_id, frame_sender);
                    streams.insert(stream_id, StreamState::ConnectorAccounts { cancellation });
                }
                return Ok(true);
            }
            if endpoint == "toolResults/watch" {
                let cancellation =
                    crate::misc_remotes::MiscRemotesApi.open_tool_results(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::ToolResults { cancellation });
                return Ok(true);
            }
            if endpoint == "terminal/watch" {
                let session_id = payload
                    .as_ref()
                    .and_then(|payload| payload.get("args"))
                    .and_then(|args| args.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let cancellation =
                    state
                        .dispatcher
                        .terminal()
                        .open_watch(session_id, &stream_id, frame_sender);
                streams.insert(stream_id, StreamState::TerminalWatch { cancellation });
                return Ok(true);
            }
            if endpoint == "terminal/retain" {
                let cancellation = state
                    .dispatcher
                    .terminal()
                    .open_retain(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::TerminalRetain { cancellation });
                return Ok(true);
            }
            if endpoint == "terminal/attach" {
                let (uplink, commands) = tokio::sync::mpsc::unbounded_channel();
                match state.dispatcher.terminal().open_attach(
                    payload.as_ref(),
                    &stream_id,
                    frame_sender,
                    commands,
                ) {
                    Ok(cancellation) => {
                        streams.insert(
                            stream_id,
                            StreamState::TerminalAttach {
                                uplink,
                                cancellation,
                            },
                        );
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
            if endpoint == "account/watch" {
                let cancellation = state.account.open_watch(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::AccountWatch { cancellation });
                return Ok(true);
            }
            if endpoint == "account/watchExpiry" {
                let cancellation = state.account.open_watch_expiry(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::AccountExpiry { cancellation });
                return Ok(true);
            }
            if endpoint == "mcpManager/watch" {
                let cancellation =
                    crate::mcp_manager::McpManagerApi.open_watch(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::McpManager { cancellation });
                return Ok(true);
            }
            if endpoint == "job/list" {
                let cancellation = crate::jobs::JobsApi.open_list(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::Jobs { cancellation });
                return Ok(true);
            }
            if endpoint == "job/follow" {
                let request = payload
                    .as_ref()
                    .and_then(|payload| payload.get("args"))
                    .and_then(|args| args.get("request"))
                    .and_then(Value::as_object);
                let session_id = request
                    .and_then(|request| request.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let job_id = request
                    .and_then(|request| request.get("jobId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let _ = frame_sender.send(json!({
                    "type": "error",
                    "streamId": stream_id,
                    "error": crate::jobs::job_not_found(session_id, job_id).to_wire(),
                }));
                return Ok(true);
            }
            if endpoint == "remoteAccess/follow" {
                let cancellation =
                    crate::remote_access::RemoteAccessApi.open_follow(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::RemoteAccess { cancellation });
                return Ok(true);
            }
            if endpoint == "sessionStatus/follow" {
                let cancellation = state
                    .dispatcher
                    .session_status()
                    .open_follow(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::SessionStatus { cancellation });
                return Ok(true);
            }
            if endpoint == "productAnalytics/watchPolicy" {
                let cancellation = crate::product_analytics::ProductAnalyticsApi
                    .open_policy(&stream_id, frame_sender);
                streams.insert(stream_id, StreamState::ProductAnalytics { cancellation });
                return Ok(true);
            }
            if endpoint == "session/observeProjections" {
                let args = payload
                    .as_ref()
                    .and_then(|payload| payload.get("args"))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match state
                    .dispatcher
                    .open_projections(&endpoint, &args, &stream_id, frame_sender)
                {
                    Ok(cancellation) => {
                        streams.insert(stream_id, StreamState::SessionProjections { cancellation });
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
            if endpoint == "workspaceFiles/changes" {
                let args = payload
                    .as_ref()
                    .and_then(|payload| payload.get("args"))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match state.dispatcher.workspace_files().open_changes(
                    &endpoint,
                    &args,
                    &stream_id,
                    frame_sender,
                ) {
                    Ok(cancellation) => {
                        streams.insert(stream_id, StreamState::WorkspaceFiles { cancellation });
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
                Live::Session {
                    session_id,
                    cursor,
                    running,
                } => StreamState::Session {
                    session_id,
                    cursor,
                    state: false,
                    running: std::sync::atomic::AtomicBool::new(running),
                },
                Live::SessionState {
                    session_id,
                    running,
                } => StreamState::Session {
                    session_id,
                    cursor: 0,
                    state: true,
                    running: std::sync::atomic::AtomicBool::new(running),
                },
                Live::Forever => StreamState::Forever,
                Live::Events { .. } => StreamState::Events,
                Live::Closed => return Ok(true),
            };
            streams.insert(stream_id, entry);
            Ok(true)
        }
        ClientFrame::Item { stream_id, value } => {
            if let Some(StreamState::TerminalAttach { uplink, .. }) = streams.get(&stream_id) {
                let _ = uplink.send(value.unwrap_or(Value::Null));
            }
            Ok(true)
        }
        ClientFrame::End { stream_id } | ClientFrame::Cancel { stream_id } => {
            match streams.remove(&stream_id) {
                Some(StreamState::ReadAloud { cancellation })
                | Some(StreamState::Workspace { cancellation })
                | Some(StreamState::WorkspaceFiles { cancellation })
                | Some(StreamState::SessionProjections { cancellation })
                | Some(StreamState::SessionControl { cancellation })
                | Some(StreamState::ProductAnalytics { cancellation })
                | Some(StreamState::SessionStatus { cancellation })
                | Some(StreamState::RemoteAccess { cancellation })
                | Some(StreamState::Jobs { cancellation })
                | Some(StreamState::McpManager { cancellation })
                | Some(StreamState::AccountWatch { cancellation })
                | Some(StreamState::AccountExpiry { cancellation })
                | Some(StreamState::TerminalWatch { cancellation })
                | Some(StreamState::TerminalRetain { cancellation })
                | Some(StreamState::TerminalAttach { cancellation, .. })
                | Some(StreamState::ToolResults { cancellation })
                | Some(StreamState::ConnectorAccounts { cancellation })
                | Some(StreamState::Plugin { cancellation }) => cancellation.cancel(),
                _ => {}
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
                        .and_then(Value::as_i64)
                        .map_or(0, |cursor| {
                            u64::try_from(cursor.saturating_add(1)).unwrap_or(0)
                        });
                    let running = state.dispatcher.session_running(&session_id);
                    (
                        frames,
                        Live::Session {
                            session_id,
                            cursor,
                            running,
                        },
                    )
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
                Ok(frames) => {
                    let running = state.dispatcher.session_running(&session_id);
                    (
                        frames,
                        Live::SessionState {
                            session_id,
                            running,
                        },
                    )
                }
                Err(failure) => (vec![failure_frame(&failure)], Live::Closed),
            }
        }
        "session/control" => (
            vec![failure_frame(&RpcFailure::gateway(
                "gateway/invocation-unavailable",
                "session/control",
                "the Session control stream is opened through the live socket",
            ))],
            Live::Closed,
        ),
        "session/observeEvent" => {
            let (session_id, cursor) = state
                .dispatcher
                .observe_event_session(payload)
                .unwrap_or_default();
            match state.dispatcher.observe_event_frames(payload) {
                Ok(frames) => (
                    frames,
                    Live::Session {
                        session_id,
                        cursor,
                        running: false,
                    },
                ),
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

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_recovery(page: &RecoveryPage) -> String {
    let command = page.command.as_deref().map_or_else(String::new, |command| {
        format!("<pre>{}</pre>", escape_html(command))
    });
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title><style>body{{margin:0;background:#0b0e14;color:#e6e6e6;font:15px/1.6 system-ui,sans-serif}}main{{max-width:42rem;margin:12vh auto;padding:0 1.5rem}}h1{{font-size:1.4rem}}p{{color:#b8c0cc}}pre{{background:#161b22;border:1px solid #30363d;border-radius:8px;padding:.9rem 1rem;overflow:auto}}code{{color:#9ecbff}}</style></head><body><main><h1>{title}</h1><p>{message}</p>{command}</main></body></html>",
        title = escape_html(&page.title),
        message = escape_html(&page.message),
        command = command,
    )
}

/// The newest Session with durable content, used to restore the chat view after
/// a full page reload (the client's current-session key is in local storage).
fn recent_content_session(sessions: &dyn SessionSource) -> Option<String> {
    let mut summaries = sessions.list().ok()?;
    summaries.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
    for summary in summaries {
        if sessions
            .artifact(&summary.session_id)
            .is_ok_and(|artifact| !artifact.events.is_empty())
        {
            return Some(summary.session_id);
        }
    }
    None
}

fn is_boot_global(row: &IndexInjection) -> bool {
    matches!(row, IndexInjection::Global { name, .. } if name == crate::BOOT_GLOBAL)
}

fn is_bridge_combo_url(src: &str) -> bool {
    src.contains("plugins/??")
}

/// A legacy sidecar's boot injections are ignored when the Rust host owns a
/// non-empty merged client roster; non-boot plugin globals, styles and scripts
/// still pass through, followed by the host's own boot injection rows.
fn merge_bridge_index_rows(
    rows: Vec<IndexInjection>,
    owner: Vec<IndexInjection>,
    host_owns_boot: bool,
) -> Vec<IndexInjection> {
    if !host_owns_boot {
        let mut rows = rows;
        if !rows.iter().any(is_boot_global) {
            rows.extend(owner);
        }
        return rows;
    }
    let mut merged = rows
        .into_iter()
        .filter(|row| match row {
            IndexInjection::Global { name, .. } => name != crate::BOOT_GLOBAL,
            IndexInjection::Script { text, .. } => {
                !(text.contains("window.__ModuleLoader__=") && text.contains("pendingQueue"))
            }
            IndexInjection::ScriptPreload { src } => !is_bridge_combo_url(src),
            IndexInjection::ScriptSrc { src, .. } => {
                !(is_bridge_combo_url(src)
                    && src.contains("@deepseek-ai/dsh-client-modules/client.js"))
            }
            IndexInjection::Style { .. } | IndexInjection::Html { .. } => true,
        })
        .collect::<Vec<_>>();
    merged.extend(owner);
    merged
}

/// Head script that points the client's current-session key at `session_id`.
///
/// It runs before the client bundle and is deliberately unconditional: after a
/// boot-graph reload the in-page state is gone, and reopening the newest
/// content Session is the persistence contract the desktop user expects.
fn resume_session_script(session_id: &str) -> IndexInjection {
    let id = serde_json::to_string(session_id).unwrap_or_else(|_| "\"\"".to_owned());
    IndexInjection::Script {
        placement: crate::boot::IndexInjectionPlacement::Head,
        text: format!(
            "(() => {{ try {{ localStorage.setItem('dsh.sessions.current', JSON.stringify({{ sessionId: {id} }})); }} catch {{}} }})();"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn account_callback_route_commits_the_grant_without_auth() {
        use async_trait::async_trait;
        use dsh_account::{
            AccountConfig, AuthTransport, GrantStore, PlatformRequest, PlatformResponse,
            TransportError,
        };
        use dsh_credentials::{
            CredentialKey, CredentialRecord, CredentialRecordInfo, CredentialsError,
        };
        use std::sync::Mutex;

        #[derive(Default)]
        struct Store {
            record: Mutex<Option<CredentialRecord>>,
        }

        impl GrantStore for Store {
            fn read_record(
                &self,
                _key: &CredentialKey,
            ) -> Result<Option<CredentialRecord>, CredentialsError> {
                Ok(self.record.lock().unwrap().clone())
            }

            fn describe_record(
                &self,
                _key: &CredentialKey,
            ) -> Result<CredentialRecordInfo, CredentialsError> {
                Ok(CredentialRecordInfo {
                    configured: self.record.lock().unwrap().is_some(),
                    kind: None,
                    writable: true,
                })
            }

            fn modify_record(
                &self,
                _key: &CredentialKey,
                mutate: &mut dyn FnMut(Option<&CredentialRecord>) -> Option<CredentialRecord>,
            ) -> Result<Option<CredentialRecord>, CredentialsError> {
                let mut slot = self.record.lock().unwrap();
                let next = mutate(slot.as_ref());
                *slot = next.clone();
                Ok(next)
            }

            fn delete_record(&self, _key: &CredentialKey) -> Result<(), CredentialsError> {
                *self.record.lock().unwrap() = None;
                Ok(())
            }
        }

        #[derive(Default)]
        struct Transport {
            state: Mutex<Option<String>>,
        }

        #[async_trait]
        impl AuthTransport for Transport {
            async fn execute(
                &self,
                request: PlatformRequest,
            ) -> Result<PlatformResponse, TransportError> {
                let body = request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_slice::<Value>(body).ok())
                    .unwrap_or(Value::Null);
                let payload = if request.url.ends_with("/auth_init") {
                    let state = body["state"].as_str().unwrap_or_default().to_owned();
                    *self.state.lock().unwrap() = Some(state.clone());
                    json!({ "code": 0, "data": { "biz_code": 0, "biz_data": {
                        "authorize_url": format!("https://platform.deepseek.com/dsh/authorize?state={state}"),
                        "authorize_id": "auth-1",
                        "expires_in": 600,
                    } } })
                } else if request.url.ends_with("/auth_exchange") {
                    json!({ "code": 0, "data": { "biz_code": 0, "biz_data": {
                        "token": "account-token-1",
                        "authorized_url": "https://platform.deepseek.com/dsh/authorized?ok=1",
                    } } })
                } else {
                    json!({ "code": 0, "data": { "biz_code": 0, "biz_data": {} } })
                };
                Ok(PlatformResponse::new(
                    200,
                    serde_json::to_vec(&payload).unwrap_or_default(),
                ))
            }
        }

        let transport = Arc::new(Transport::default());
        let account = Arc::new(
            dsh_account::DeepSeekAccount::mount(
                AccountConfig::default(),
                transport.clone(),
                Arc::new(Store::default()),
            )
            .expect("account"),
        );
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("index.html"), "<html></html>").expect("index");
        let config = WebServerConfig::loopback(directory.path(), WebAuth::Anonymous)
            .with_account(crate::account_api::AccountApi::with_service(account));
        let server = start_server(config).await.expect("server");
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client");
        let origin = server.url();
        let start = client
            .post(format!("{origin}/api/account/startSignIn"))
            .json(&json!({
                "type": "client-request",
                "rpcId": "1",
                "method": "account/startSignIn",
                "payload": { "args": {
                    "client": { "version": "1.0.0", "locale": "en", "timezoneOffsetSeconds": 0 },
                    "callbackOrigin": origin,
                    "loginSource": "web",
                } },
            }))
            .send()
            .await
            .expect("start")
            .json::<Value>()
            .await
            .expect("json");
        assert_eq!(start["result"]["ok"], true, "{start}");
        assert_eq!(
            start["result"]["value"]["attempt"]["phase"],
            "waiting-browser"
        );
        let state = transport.state.lock().unwrap().clone().expect("state");
        let callback = client
            .get(format!("{origin}/oauth/callback?state={state}&code=code-1"))
            .send()
            .await
            .expect("callback");
        assert_eq!(callback.status(), StatusCode::FOUND);
        let state_reply = client
            .post(format!("{origin}/api/account/getState"))
            .json(&json!({
                "type": "client-request",
                "rpcId": "2",
                "method": "account/getState",
                "payload": { "args": {} },
            }))
            .send()
            .await
            .expect("state")
            .json::<Value>()
            .await
            .expect("json");
        assert_eq!(
            state_reply["result"]["value"]["status"], "credential-stored",
            "{state_reply}"
        );
        server.shutdown().await;
    }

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
    async fn boot_revision_tracks_a_change_in_client_modules() {
        struct Dynamic {
            rows: Mutex<Vec<ClientModuleRow>>,
        }

        impl ClientModuleSource for Dynamic {
            fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
                Ok(self.rows.lock().expect("rows").clone())
            }
        }

        fn row(id: &str, bundle: PathBuf) -> ClientModuleRow {
            ClientModuleRow {
                id: id.to_owned(),
                bundle,
                rev: "1".to_owned(),
                inject: Vec::new(),
                external: Vec::new(),
                immediately: false,
                isolation: None,
                assets: None,
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
        let first_bundle = dir.path().join("first.js");
        std::fs::write(&first_bundle, "export {}").expect("bundle");
        let source = Arc::new(Dynamic {
            rows: Mutex::new(vec![row("first", first_bundle)]),
        });
        let config = WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_client_modules(source.clone());
        let server = start_server(config).await.expect("server");
        let client = reqwest::Client::new();
        let revision = |value: &Value| value["rev"].as_str().map(str::to_owned);
        let first = client
            .get(format!("{}/api/boot-revision", server.url()))
            .send()
            .await
            .expect("first")
            .json::<Value>()
            .await
            .expect("first json");

        let second_bundle = dir.path().join("second.js");
        std::fs::write(&second_bundle, "export {}").expect("bundle");
        source
            .rows
            .lock()
            .expect("rows")
            .push(row("second", second_bundle));

        let second = client
            .get(format!("{}/api/boot-revision", server.url()))
            .send()
            .await
            .expect("second")
            .json::<Value>()
            .await
            .expect("second json");
        assert!(revision(&first).is_some());
        assert!(revision(&second).is_some());
        assert_ne!(revision(&first), revision(&second));
        server.shutdown().await;
    }

    #[tokio::test]
    async fn boot_revision_prefers_host_graph_over_sidecar_source() {
        use async_trait::async_trait;
        use std::sync::Arc;

        struct Source(PathBuf);

        impl ClientModuleSource for Source {
            fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
                Ok(vec![ClientModuleRow {
                    id: "host-row".to_owned(),
                    bundle: self.0.clone(),
                    rev: "host-row-rev".to_owned(),
                    inject: Vec::new(),
                    external: Vec::new(),
                    immediately: true,
                    isolation: None,
                    assets: None,
                }])
            }
        }

        #[derive(Debug)]
        struct SidecarRevision;

        #[async_trait]
        impl crate::BootRevisionSource for SidecarRevision {
            async fn rev(&self) -> Result<String, String> {
                Ok("sidecar-rev".to_owned())
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
        let bundle = dir.path().join("client.js");
        std::fs::write(&bundle, "window.HOST_GRAPH = true").expect("bundle");
        let config = WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_client_modules(Arc::new(Source(bundle)))
            .with_boot_revision_source(Arc::new(SidecarRevision));
        let server = start_server(config).await.expect("server");
        let revision = reqwest::Client::new()
            .get(format!("{}/api/boot-revision", server.url()))
            .send()
            .await
            .expect("revision")
            .json::<Value>()
            .await
            .expect("revision json");
        let rev = revision["rev"].as_str().expect("rev");
        assert_ne!(rev, "sidecar-rev");
        assert_eq!(rev.len(), 12);
        assert!(rev.chars().all(|character| character.is_ascii_hexdigit()));
        server.shutdown().await;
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
    async fn serves_plugin_manager_detail_images_and_head_without_body() {
        struct Images;

        #[async_trait::async_trait]
        impl crate::plugin_manager::BundleSource for Images {
            async fn list(&self) -> Result<Value, String> {
                Ok(json!([]))
            }

            async fn detail_image(
                &self,
                _name: &str,
                _document: &str,
                path: &str,
            ) -> Result<Option<dsh_plugin_detail::DetailImage>, dsh_plugin_detail::DetailFailure>
            {
                Ok(
                    (path == "img/a.png").then(|| dsh_plugin_detail::DetailImage {
                        bytes: b"png".to_vec(),
                        media_type: "image/png".to_owned(),
                    }),
                )
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
        let config = WebServerConfig::loopback(dir.path(), WebAuth::Anonymous).with_plugin_manager(
            crate::plugin_manager::PluginManagerApi::with_source(Arc::new(Images)),
        );
        let server = start_server(config).await.expect("server");
        let client = reqwest::Client::new();
        let url = |path: &str| {
            format!(
                "{}/api/plugin-manager/detail-file?bundle=b&document=node_modules/b/README.md&path={path}",
                server.url()
            )
        };
        let image = client.get(url("img/a.png")).send().await.expect("image");
        assert_eq!(image.status(), StatusCode::OK);
        assert_eq!(image.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(image.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(image.text().await.expect("body"), "png");
        let head = client.head(url("img/a.png")).send().await.expect("head");
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.text().await.expect("body"), "");
        let missing = client
            .get(url("img/missing.png"))
            .send()
            .await
            .expect("missing");
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(missing.text().await.expect("body"), "not found");
    }

    #[tokio::test]
    async fn plugin_manager_detail_images_require_the_launch_credential() {
        struct AuthImages;

        #[async_trait::async_trait]
        impl crate::plugin_manager::BundleSource for AuthImages {
            async fn list(&self) -> Result<Value, String> {
                Ok(json!([]))
            }

            async fn detail_image(
                &self,
                _name: &str,
                _document: &str,
                _path: &str,
            ) -> Result<Option<dsh_plugin_detail::DetailImage>, dsh_plugin_detail::DetailFailure>
            {
                Ok(Some(dsh_plugin_detail::DetailImage {
                    bytes: b"png".to_vec(),
                    media_type: "image/png".to_owned(),
                }))
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
        let config = WebServerConfig::loopback(dir.path(), WebAuth::Required("secret".to_owned()))
            .with_plugin_manager(crate::plugin_manager::PluginManagerApi::with_source(
                Arc::new(AuthImages),
            ));
        let server = start_server(config).await.expect("server");
        let client = reqwest::Client::new();
        let url = format!(
            "{}/api/plugin-manager/detail-file?bundle=b&document=node_modules/b/README.md&path=img/a.png",
            server.url()
        );
        let refused = client.get(&url).send().await.expect("refused");
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        let allowed = client
            .get(&url)
            .header("x-dsh-token", "secret")
            .send()
            .await
            .expect("allowed");
        assert_eq!(allowed.status(), StatusCode::OK);
        assert_eq!(allowed.text().await.expect("body"), "png");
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
    #[test]
    fn recovery_page_escapes_its_message_and_shows_the_command() {
        let page = RecoveryPage {
            title: "Harness <failed>".to_owned(),
            message: "sidecar said <script>alert(1)</script>".to_owned(),
            command: Some("dsh-status --ensure-web-profile --install".to_owned()),
        };
        let html = render_recovery(&page);
        assert!(html.contains("Harness &lt;failed&gt;"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("dsh-status --ensure-web-profile --install"));
    }

    #[tokio::test]
    async fn serves_the_recovery_document_instead_of_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html>shell</html>").expect("index");
        let config =
            WebServerConfig::loopback(dir.path(), WebAuth::Anonymous).with_recovery(RecoveryPage {
                title: "Harness could not start".to_owned(),
                message: "sidecar failed <badly>".to_owned(),
                command: Some("dsh-status --ensure-web-profile --install".to_owned()),
            });
        let server = start_server(config).await.expect("server");
        let response = reqwest::get(format!("{}/", server.url()))
            .await
            .expect("document");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = response.text().await.expect("body");
        assert!(body.contains("Harness could not start"));
        assert!(body.contains("sidecar failed &lt;badly&gt;"));
        assert!(body.contains("dsh-status --ensure-web-profile --install"));
        assert!(!body.contains("shell"));
    }

    #[tokio::test]
    async fn arbitrary_plugin_routes_are_proxied_to_the_sidecar() {
        let plugin = axum::Router::new()
            .route(
                "/dsh-windows-mcp/state",
                get(|| async { (StatusCode::OK, "{\"enabled\":false}") }),
            )
            .route(
                "/dsh-windows-mcp/prepare",
                axum::routing::post(|body: String| async move { (StatusCode::OK, body) }),
            )
            .route(
                "/dsh-windows-mcp/cookie",
                get(|headers: HeaderMap| async move {
                    (
                        StatusCode::OK,
                        headers
                            .get(header::COOKIE)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or("")
                            .to_owned(),
                    )
                }),
            )
            .route(
                "/plugins/lingshu/meta",
                get(|| async { (StatusCode::OK, "{\"ready\":true}") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("plugin port");
        let port = listener.local_addr().expect("plugin addr").port();
        let plugin = tokio::spawn(async move { axum::serve(listener, plugin).await });
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html>shell</html>").expect("index");
        let config =
            WebServerConfig::loopback(dir.path(), WebAuth::Anonymous).with_plugin_http_port(port);
        let server = start_server(config).await.expect("server");
        let client = reqwest::Client::new();
        let state = client
            .get(format!("{}/dsh-windows-mcp/state", server.url()))
            .send()
            .await
            .expect("state");
        assert_eq!(state.status(), StatusCode::OK);
        assert_eq!(state.text().await.expect("body"), "{\"enabled\":false}");
        let prepare = client
            .post(format!("{}/dsh-windows-mcp/prepare", server.url()))
            .body("install")
            .send()
            .await
            .expect("prepare");
        assert_eq!(prepare.status(), StatusCode::OK);
        assert_eq!(prepare.text().await.expect("body"), "install");
        // The host authenticated the browser already; a large accumulated
        // dsh-auth jar must not reach (and 431) the sidecar route table.
        let large_cookie = format!("dsh-auth-{}={}", "a".repeat(43), "b".repeat(180));
        let cookie = client
            .get(format!("{}/dsh-windows-mcp/cookie", server.url()))
            .header(header::COOKIE, large_cookie)
            .send()
            .await
            .expect("cookie");
        assert_eq!(cookie.status(), StatusCode::OK);
        assert_eq!(cookie.text().await.expect("body"), "");
        let plugin_namespaced = client
            .get(format!("{}/plugins/lingshu/meta", server.url()))
            .send()
            .await
            .expect("plugin namespaced");
        assert_eq!(plugin_namespaced.status(), StatusCode::OK);
        assert_eq!(
            plugin_namespaced.text().await.expect("body"),
            "{\"ready\":true}"
        );
        let unknown = client
            .get(format!("{}/dsh-windows-mcp/missing", server.url()))
            .send()
            .await
            .expect("unknown");
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert!(!unknown.text().await.expect("body").contains("shell"));
        plugin.abort();
    }

    #[test]
    fn legacy_bridge_boot_rows_are_replaced_but_plugin_globals_survive() {
        let rows = vec![
            IndexInjection::Global {
                name: "__DSH_CONTACT_CONFIG__".to_owned(),
                value: json!({"contactFormUrl": "https://example.invalid"}),
            },
            IndexInjection::Script {
                placement: crate::boot::IndexInjectionPlacement::Head,
                text: "(()=>{const pendingQueue=[];window.__ModuleLoader__={mode:\"queue\",pendingQueue}})()".to_owned(),
            },
            IndexInjection::ScriptPreload {
                src: "http://127.0.0.1:9/plugins/??@deepseek-ai/dsh-client-ui-file-actions/client.js&rev=old"
                    .to_owned(),
            },
            IndexInjection::ScriptSrc {
                placement: crate::boot::IndexInjectionPlacement::Head,
                src: "/plugins/??@deepseek-ai/dsh-client-modules/client.js&rev=old".to_owned(),
            },
            IndexInjection::Global {
                name: crate::BOOT_GLOBAL.to_owned(),
                value: json!({"rev": "old", "release": {"version": "0.2.3-alpha.3"}}),
            },
            IndexInjection::ScriptPreload {
                src: "/assets/plugin-preload.js".to_owned(),
            },
        ];
        let owner = vec![IndexInjection::Global {
            name: crate::BOOT_GLOBAL.to_owned(),
            value: json!({"rev": "host", "release": {"version": "0.3.0-rc.2"}}),
        }];
        let merged = merge_bridge_index_rows(rows, owner, true);
        assert!(matches!(
            &merged[0],
            IndexInjection::Global { name, .. } if name == "__DSH_CONTACT_CONFIG__"
        ));
        assert!(matches!(
            &merged[1],
            IndexInjection::ScriptPreload { src } if src == "/assets/plugin-preload.js"
        ));
        assert_eq!(merged.len(), 3);
        assert!(matches!(
            &merged[2],
            IndexInjection::Global { name, value }
                if name == crate::BOOT_GLOBAL && value["rev"] == "host"
        ));
    }

    #[tokio::test]
    async fn host_client_modules_win_over_stale_sidecar_bootstrap_asset() {
        use async_trait::async_trait;
        use std::sync::Arc;

        struct Source(ClientModuleRow);

        impl ClientModuleSource for Source {
            fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
                Ok(vec![self.0.clone()])
            }
        }

        #[derive(Debug)]
        struct StaleAssets;

        #[async_trait]
        impl crate::ClientAssetSource for StaleAssets {
            async fn asset(
                &self,
                _method: &str,
                _url: &str,
                _if_none_match: Option<&str>,
            ) -> Result<Option<crate::ClientAsset>, String> {
                Ok(Some(crate::ClientAsset {
                    status: 200,
                    headers: Vec::new(),
                    body: b"STALE_BOOTSTRAP".to_vec(),
                }))
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
        let bundle = dir.path().join("client.js");
        std::fs::write(&bundle, "window.CURRENT_BOOTSTRAP = true").expect("bundle");
        let source = Arc::new(Source(ClientModuleRow {
            id: "@deepseek-ai/dsh-client-modules".to_owned(),
            bundle,
            rev: "host-rev".to_owned(),
            inject: Vec::new(),
            external: Vec::new(),
            immediately: true,
            isolation: None,
            assets: None,
        }));
        let config = WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_client_modules(source)
            .with_client_assets(Arc::new(StaleAssets));
        let server = start_server(config).await.expect("server");
        let client = reqwest::Client::new();
        let bootstrap = client
            .get(format!(
                "{}/plugins/??@deepseek-ai/dsh-client-modules/client.js&rev=host-rev",
                server.url()
            ))
            .send()
            .await
            .expect("bootstrap");
        assert_eq!(bootstrap.status(), StatusCode::OK);
        let body = bootstrap.text().await.expect("body");
        assert!(body.contains("CURRENT_BOOTSTRAP"), "{body}");
        assert!(!body.contains("STALE_BOOTSTRAP"), "{body}");
        let fallback = client
            .get(format!("{}/plugins/unknown/client.js", server.url()))
            .send()
            .await
            .expect("fallback");
        assert_eq!(fallback.status(), StatusCode::OK);
        assert_eq!(fallback.text().await.expect("body"), "STALE_BOOTSTRAP");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn plugin_events_follow_serves_the_host_owned_graph() {
        use async_trait::async_trait;
        use futures::{SinkExt, StreamExt};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Source(ClientModuleRow);

        impl ClientModuleSource for Source {
            fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
                Ok(vec![self.0.clone()])
            }
        }

        #[derive(Debug)]
        struct NoSidecarStreams(Arc<AtomicBool>);

        #[async_trait]
        impl crate::RemoteStreams for NoSidecarStreams {
            fn open(
                &self,
                _stream_id: &str,
                _namespace: &str,
                _method: &str,
                _args: &Value,
                _sender: tokio::sync::mpsc::UnboundedSender<Value>,
            ) -> Result<tokio_util::sync::CancellationToken, RpcFailure> {
                self.0.store(true, Ordering::SeqCst);
                Ok(tokio_util::sync::CancellationToken::new())
            }

            fn cancel(&self, _stream_id: &str) {}
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
        let bundle = dir.path().join("client.js");
        std::fs::write(&bundle, "window.HOST_GRAPH = true").expect("bundle");
        let source = Arc::new(Source(ClientModuleRow {
            id: "host-row".to_owned(),
            bundle,
            rev: "host-rev".to_owned(),
            inject: Vec::new(),
            external: Vec::new(),
            immediately: true,
            isolation: None,
            assets: None,
        }));
        let forwarded = Arc::new(AtomicBool::new(false));
        let config = WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_client_modules(source)
            .with_release("0.3.0-rc.2")
            .with_remote_streams(Arc::new(NoSidecarStreams(Arc::clone(&forwarded))));
        let server = start_server(config).await.expect("server");
        let url = format!("ws://{}/api/remote.mux", server.addr());
        let (mut socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("ws connect");
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                json!({
                    "type": "open",
                    "streamId": "hmr",
                    "endpoint": "pluginEvents/follow",
                    "payload": { "args": {} },
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send open");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let frame = loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let message = tokio::time::timeout(remaining, socket.next())
                .await
                .expect("frame timeout")
                .expect("frame")
                .expect("ok frame");
            match message {
                tokio_tungstenite::tungstenite::Message::Ping(_)
                | tokio_tungstenite::tungstenite::Message::Pong(_) => continue,
                tokio_tungstenite::tungstenite::Message::Text(text) => {
                    break serde_json::from_str::<Value>(&text).expect("json");
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        };
        assert_eq!(frame["type"], "item");
        assert_eq!(frame["streamId"], "hmr");
        assert_eq!(frame["value"]["type"], "baseline");
        assert_eq!(frame["value"]["graph"]["entries"][0]["id"], "host-row");
        assert_eq!(frame["value"]["graph"]["release"]["version"], "0.3.0-rc.2");
        assert!(
            !forwarded.load(Ordering::SeqCst),
            "pluginEvents/follow must not be forwarded to the sidecar"
        );
        server.shutdown().await;
    }
}
