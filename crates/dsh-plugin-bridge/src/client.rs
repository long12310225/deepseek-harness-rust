//! Stdio transport, request/response correlation, and process supervision.
//!
//! One reader task owns stdout: it resolves pending host requests, answers
//! sidecar-initiated `service/invoke` requests, and fans notifications out to
//! subscribers. The reader's end of stream is the crash signal: pending calls
//! fail with [`BridgeError::Crashed`], the exit code is published, and every
//! later call fails with [`BridgeError::Closed`] instead of hanging.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, broadcast, oneshot, watch};

use crate::error::{BridgeError, RpcFailure, ServiceError};
use crate::protocol::{
    self, CommandDisposed, CommandRegistered, EventFrame, PluginFailure, PluginNotification,
    PluginsChanged, RemoteStreamFrame, RpcErrorFrame, SettingsChanged, ToolDisposed,
    ToolRegistered, WatchOptions,
};
use crate::service::ServiceHost;

/// How many stderr lines the transport keeps for diagnostics.
const STDERR_TAIL_LINES: usize = 200;

/// Where the sidecar executable lives and which profile it boots.
#[derive(Debug, Clone)]
pub struct SidecarConfig {
    /// Node executable; defaults to `DSH_NODE` or `node`.
    pub node: PathBuf,
    /// Absolute path of the sidecar entry (`sidecar/plugin-host/dist/index.js`).
    pub entry: PathBuf,
    /// `--home` for the sidecar: the Harness home containing `profiles/`.
    pub home: Option<PathBuf>,
    /// Absolute overlay patch files, in application order.
    pub overlays: Vec<PathBuf>,
    /// Working directory for the sidecar process.
    pub cwd: Option<PathBuf>,
    /// Deadline for one request.
    pub request_timeout: Duration,
    /// Deadline for orderly shutdown before the process is killed.
    pub shutdown_timeout: Duration,
    /// Harness product version the compatibility preflight checks against.
    ///
    /// The launcher names this because the Rust workspace version is not the
    /// shipped Harness version; it defaults to this crate's version for tests.
    pub harness_version: String,
    /// Hot-reload watch settings; `None` asks the sidecar's defaults.
    pub watch: Option<WatchOptions>,
    /// Extra environment entries for the sidecar process.
    pub env: Vec<(String, String)>,
}

impl SidecarConfig {
    /// Build a configuration for one sidecar entry.
    #[must_use]
    pub fn new(entry: impl Into<PathBuf>) -> Self {
        Self {
            node: std::env::var_os("DSH_NODE").map_or_else(|| PathBuf::from("node"), PathBuf::from),
            entry: entry.into(),
            home: None,
            overlays: Vec::new(),
            cwd: None,
            request_timeout: Duration::from_secs(30),
            shutdown_timeout: Duration::from_secs(10),
            harness_version: env!("CARGO_PKG_VERSION").to_owned(),
            watch: None,
            env: Vec::new(),
        }
    }

    /// Set the Harness home the sidecar boots profiles from.
    #[must_use]
    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// Append one overlay patch file.
    #[must_use]
    pub fn with_overlay(mut self, overlay: impl Into<PathBuf>) -> Self {
        self.overlays.push(overlay.into());
        self
    }

    /// Override the request deadline.
    #[must_use]
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Name the Harness product version the compatibility preflight checks against.
    #[must_use]
    pub fn with_harness_version(mut self, version: impl Into<String>) -> Self {
        self.harness_version = version.into();
        self
    }

    /// Set the hot-reload watch behavior; `None` asks the sidecar's defaults.
    #[must_use]
    pub fn with_watch(mut self, watch: Option<WatchOptions>) -> Self {
        self.watch = watch;
        self
    }
}

/// What a pending request settled to.
enum PendingOutcome {
    /// The sidecar answered with a result.
    Value(Value),
    /// The sidecar answered with an error frame.
    Error(RpcErrorFrame),
    /// The process exited before answering.
    Exited,
}

/// A running sidecar process and its protocol state.
pub struct SidecarClient {
    command: String,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Child>,
    pending: Mutex<HashMap<u64, oneshot::Sender<PendingOutcome>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    exit: watch::Sender<Option<i32>>,
    notifications: broadcast::Sender<PluginNotification>,
    stderr: Mutex<VecDeque<String>>,
    services: Arc<dyn ServiceHost>,
    request_timeout: Duration,
    shutdown_timeout: Duration,
}

impl std::fmt::Debug for SidecarClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SidecarClient")
            .field("command", &self.command)
            .field("closed", &self.closed.load(Ordering::SeqCst))
            .finish()
    }
}

impl SidecarClient {
    /// Spawn the sidecar and start reading its stdout.
    ///
    /// # Errors
    /// Returns [`BridgeError::Spawn`] when the process cannot be started.
    pub async fn spawn(
        config: &SidecarConfig,
        services: Arc<dyn ServiceHost>,
    ) -> Result<Arc<Self>, BridgeError> {
        let mut command = Command::new(&config.node);
        command.arg(&config.entry);
        if let Some(home) = &config.home {
            command.arg("--home").arg(home);
        }
        for overlay in &config.overlays {
            command.arg("--overlay").arg(overlay);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in &config.env {
            command.env(key, value);
        }
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().map_err(|error| BridgeError::Spawn {
            command: format!("{} {}", config.node.display(), config.entry.display()),
            message: error.to_string(),
        })?;
        let stdin = child.stdin.take().ok_or_else(|| BridgeError::Spawn {
            command: config.node.display().to_string(),
            message: "child stdin was not piped".to_owned(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| BridgeError::Spawn {
            command: config.node.display().to_string(),
            message: "child stdout was not piped".to_owned(),
        })?;
        let stderr = child.stderr.take();
        let (exit_sender, _exit_receiver) = watch::channel(None);
        let (notifications, _) = broadcast::channel(256);
        let client = Arc::new(Self {
            command: format!("{} {}", config.node.display(), config.entry.display()),
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(child),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            exit: exit_sender,
            notifications,
            stderr: Mutex::new(VecDeque::new()),
            services,
            request_timeout: config.request_timeout,
            shutdown_timeout: config.shutdown_timeout,
        });
        let reader_client = Arc::clone(&client);
        tokio::spawn(async move {
            reader_client.read_loop(BufReader::new(stdout)).await;
        });
        if let Some(stderr) = stderr {
            let stderr_client = Arc::clone(&client);
            tokio::spawn(async move {
                stderr_client.pump_stderr(stderr).await;
            });
        }
        Ok(client)
    }

    /// Executable and entry, for diagnostics.
    #[must_use]
    pub fn command_line(&self) -> &str {
        &self.command
    }

    /// Whether the sidecar is still running.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    /// Process exit code, once the sidecar exited.
    #[must_use]
    pub fn exit_code(&self) -> Option<i32> {
        *self.exit.borrow()
    }

    /// The most recent stderr lines the sidecar wrote.
    #[must_use]
    pub async fn stderr_tail(&self) -> Vec<String> {
        self.stderr.lock().await.iter().cloned().collect()
    }

    /// Subscribe to every sidecar notification from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<PluginNotification> {
        self.notifications.subscribe()
    }

    async fn pump_stderr(&self, stderr: tokio::process::ChildStderr) {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut tail = self.stderr.lock().await;
            if tail.len() == STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line);
        }
    }

    async fn write_frame(&self, frame: &Value) -> Result<(), BridgeError> {
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err(BridgeError::Closed);
        };
        let mut line = frame.to_string();
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() {
            drop(guard);
            self.closed.store(true, Ordering::SeqCst);
            return Err(BridgeError::Closed);
        }
        if stdin.flush().await.is_err() {
            drop(guard);
            self.closed.store(true, Ordering::SeqCst);
            return Err(BridgeError::Closed);
        }
        Ok(())
    }

    /// Send one notification (no response expected).
    ///
    /// # Errors
    /// Returns [`BridgeError::Closed`] when the sidecar is not running.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), BridgeError> {
        if !self.is_alive() {
            return Err(BridgeError::Closed);
        }
        self.write_frame(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
    }

    /// Send one request and await its answer.
    ///
    /// # Errors
    /// Returns [`BridgeError::Closed`] when the sidecar is not running,
    /// [`BridgeError::Timeout`] when the deadline expires, and
    /// [`BridgeError::Rpc`] when the sidecar answers with an error frame.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, BridgeError> {
        self.request_with_timeout(method, params, self.request_timeout)
            .await
    }

    /// Send one request with an explicit deadline.
    ///
    /// # Errors
    /// See [`Self::request`].
    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, BridgeError> {
        if !self.is_alive() {
            return Err(BridgeError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(id, sender);
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(error) = self.write_frame(&frame).await {
            self.pending.lock().await.remove(&id);
            return Err(error);
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(PendingOutcome::Value(value))) => Ok(value),
            Ok(Ok(PendingOutcome::Error(frame))) => Err(BridgeError::Rpc(Box::new(RpcFailure {
                method: method.to_owned(),
                code: frame.code,
                message: frame.message,
                data: frame.data,
            }))),
            Ok(Ok(PendingOutcome::Exited)) | Ok(Err(_)) => Err(BridgeError::Crashed {
                status: self.status_text(),
            }),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(BridgeError::Timeout {
                    method: method.to_owned(),
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                })
            }
        }
    }

    fn status_text(&self) -> String {
        self.exit_code()
            .map_or_else(|| "unknown".to_owned(), |code| format!("code {code}"))
    }

    async fn read_loop(self: Arc<Self>, reader: BufReader<tokio::process::ChildStdout>) {
        let mut lines = reader.lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            Arc::clone(&self).handle_line(trimmed).await;
        }
        self.finish().await;
    }

    async fn handle_line(self: Arc<Self>, line: &str) {
        let frame: Value = match serde_json::from_str(line) {
            Ok(frame) => frame,
            Err(error) => {
                self.publish(PluginNotification::Other {
                    method: "$invalid".to_owned(),
                    params: json!({"line": line, "error": error.to_string()}),
                });
                return;
            }
        };
        let has_method = frame.get("method").and_then(Value::as_str).is_some();
        if has_method {
            // Direction is decided by the method member, not by the id type: the
            // sidecar's request ids are numbers, just like the host's.
            if let Some(id) = frame.get("id").cloned() {
                Arc::clone(&self).handle_sidecar_request(id, frame).await;
                return;
            }
            self.handle_notification(frame);
            return;
        }
        self.handle_response(frame).await;
    }

    async fn handle_response(&self, frame: Value) {
        let Some(id) = frame.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(sender) = self.pending.lock().await.remove(&id) else {
            return;
        };
        if let Some(error) = frame.get("error") {
            match serde_json::from_value::<RpcErrorFrame>(error.clone()) {
                Ok(parsed) => {
                    let _ = sender.send(PendingOutcome::Error(parsed));
                }
                Err(_) => {
                    let _ = sender.send(PendingOutcome::Error(RpcErrorFrame {
                        code: protocol::codes::INTERNAL_ERROR,
                        message: error.to_string(),
                        data: None,
                    }));
                }
            }
            return;
        }
        let _ = sender.send(PendingOutcome::Value(
            frame.get("result").cloned().unwrap_or(Value::Null),
        ));
    }

    fn handle_notification(&self, frame: Value) {
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        if method == "event" {
            match serde_json::from_value::<EventFrame>(params) {
                Ok(event) => self.publish(PluginNotification::Event(event)),
                Err(error) => self.publish(PluginNotification::Other {
                    method: method.to_owned(),
                    params: json!({"error": error.to_string()}),
                }),
            }
            return;
        }
        let parsed = match method {
            "tool/registered" => serde_json::from_value::<ToolRegistered>(params.clone())
                .map(PluginNotification::ToolRegistered)
                .ok(),
            "tool/disposed" => serde_json::from_value::<ToolDisposed>(params.clone())
                .map(PluginNotification::ToolDisposed)
                .ok(),
            "command/registered" => serde_json::from_value::<CommandRegistered>(params.clone())
                .map(PluginNotification::CommandRegistered)
                .ok(),
            "command/disposed" => serde_json::from_value::<CommandDisposed>(params.clone())
                .map(PluginNotification::CommandDisposed)
                .ok(),
            "settings/changed" => serde_json::from_value::<SettingsChanged>(params.clone())
                .map(PluginNotification::SettingsChanged)
                .ok(),
            "plugin/failed" => serde_json::from_value::<PluginFailure>(params.clone())
                .map(PluginNotification::PluginFailed)
                .ok(),
            "plugins/changed" => serde_json::from_value::<PluginsChanged>(params.clone())
                .map(PluginNotification::PluginsChanged)
                .ok(),
            "remote/stream" => serde_json::from_value::<RemoteStreamFrame>(params.clone())
                .map(PluginNotification::RemoteStream)
                .ok(),
            _ => None,
        };
        match parsed {
            Some(notification) => self.publish(notification),
            None => self.publish(PluginNotification::Other {
                method: method.to_owned(),
                params,
            }),
        }
    }

    async fn handle_sidecar_request(self: Arc<Self>, id: Value, frame: Value) {
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let services = Arc::clone(&self.services);
        let client = Arc::clone(&self);
        tokio::spawn(async move {
            let response = if method == "service/invoke" {
                let service = params
                    .get("service")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = params
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let args = params
                    .get("args")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                match services.invoke(&service, &name, &args).await {
                    Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
                    Err(ServiceError { code, message }) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": protocol::codes::SERVICE_FAILED,
                            "message": message,
                            "data": {"code": code},
                        },
                    }),
                }
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": protocol::codes::METHOD_NOT_FOUND,
                        "message": format!("method not found: {method}"),
                    },
                })
            };
            let _ = client.write_frame(&response).await;
        });
    }

    fn publish(&self, notification: PluginNotification) {
        let _ = self.notifications.send(notification);
    }

    /// Mark the sidecar dead, fail every pending call, and publish the exit.
    async fn finish(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let mut pending = self.pending.lock().await;
            for (_, sender) in pending.drain() {
                let _ = sender.send(PendingOutcome::Exited);
            }
        }
        let code = {
            let mut child = self.child.lock().await;
            match child.wait().await {
                Ok(status) => status.code(),
                Err(_) => None,
            }
        };
        let _ = self.exit.send(code);
        self.publish(PluginNotification::Exited { code });
    }

    /// Ask the sidecar to dispose its tree and leave, then reap it.
    ///
    /// # Errors
    /// Returns a [`BridgeError`] when the shutdown request itself fails. A
    /// sidecar that ignores the request is killed after the shutdown deadline.
    pub async fn shutdown(&self) -> Result<Value, BridgeError> {
        if !self.is_alive() {
            return Ok(json!({"ok": false, "reason": "not running"}));
        }
        let timeout = self.shutdown_timeout;
        let result = self
            .request_with_timeout("shutdown", json!({}), timeout)
            .await;
        // Closing stdin after the answer ends the reader loop even when the
        // process lingers; the child is reaped there.
        self.stdin.lock().await.take();
        let mut exit = self.exit.subscribe();
        let exited = tokio::time::timeout(timeout, async {
            loop {
                if exit.borrow().is_some() {
                    return;
                }
                if exit.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        if exited.is_err() {
            let mut child = self.child.lock().await;
            let _ = child.start_kill();
        }
        result
    }

    /// Wait until the sidecar leaves, up to `timeout`.
    pub async fn wait_for_exit(&self, timeout: Duration) -> Option<i32> {
        let mut exit = self.exit.subscribe();
        let _ = tokio::time::timeout(timeout, async {
            loop {
                if exit.borrow().is_some() {
                    return;
                }
                if exit.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        self.exit_code()
    }
}
