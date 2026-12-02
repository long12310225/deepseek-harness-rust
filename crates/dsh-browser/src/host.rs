//! The Playwright-driving Node helper process.
//!
//! `tools/browser-host/host.mjs` speaks newline JSON-RPC over stdio and drives
//! Chromium through Playwright. One host process owns one browser, so it is
//! spawned lazily per live Session and its calls are serialized: the oracle's
//! `SessionResources` queue semantics without a per-call process.
//!
//! Requests are `{"id":N,"method":"call","tool":"browser_click","arguments":{…},
//! "cwd":"…"}`; responses are `{"id":N,"ok":true,"result":{…}}` or
//! `{"id":N,"ok":false,"error":"…"}`. The helper never composes model-facing
//! text: it returns page state, the snapshot tree, generated code, and image
//! bytes, and [`crate::render`] frames them.

use crate::config::{BrowserConfig, BrowserMode};
use crate::error::BrowserSessionError;
use crate::render::PageState;
use crate::snapshot::SnapshotNode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, oneshot};

/// Default per-call timeout when the provider config names none.
pub const DEFAULT_CALL_TIMEOUT_MS: u64 = 120_000;

/// Process-level configuration for the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserHostConfig {
    /// Node executable that runs the helper.
    pub node_executable: PathBuf,
    /// The helper script (`tools/browser-host/host.mjs`).
    pub helper_script: PathBuf,
    /// Directory whose `node_modules` holds `playwright`.
    pub playwright_root: PathBuf,
    /// Provider-level browser configuration.
    pub browser: BrowserConfig,
}

/// A coded helper failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct HostError {
    /// Stable machine code (`BROWSER_HOST_UNAVAILABLE`, `BROWSER_HOST_EXITED`,
    /// `BROWSER_HOST_TIMEOUT`, `BROWSER_HOST_PROTOCOL`).
    pub code: String,
    /// Human-readable failure text.
    pub message: String,
}

impl HostError {
    /// Build a failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// One tab as the helper reports it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TabView {
    /// Tab title.
    pub title: String,
    /// Tab URL.
    pub url: String,
    /// Whether this is the current tab.
    #[serde(default)]
    pub current: bool,
    /// Whether the renderer crashed.
    #[serde(default)]
    pub crashed: bool,
}

/// The `### Page` data.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PageView {
    /// Page URL.
    pub url: String,
    /// Page title.
    #[serde(default)]
    pub title: Option<String>,
    /// Non-2xx main document status.
    #[serde(default)]
    pub http_status: Option<u16>,
    /// Status text for `httpStatus`.
    #[serde(default)]
    pub status_text: Option<String>,
    /// Whether the renderer crashed.
    #[serde(default)]
    pub crashed: bool,
    /// Console errors since the page loaded.
    #[serde(default)]
    pub console_errors: u32,
    /// Console warnings since the page loaded.
    #[serde(default)]
    pub console_warnings: u32,
}

impl From<PageView> for PageState {
    fn from(view: PageView) -> Self {
        // The pinned server prints the status only for non-2xx/3xx documents.
        let http_status = view
            .http_status
            .filter(|status| *status < 200 || *status >= 300)
            .map(|status| (status, view.status_text));
        Self {
            url: view.url,
            title: view.title,
            http_status,
            crashed: view.crashed,
            console_errors: view.console_errors,
            console_warnings: view.console_warnings,
        }
    }
}

/// The snapshot the helper captured for a call.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotView {
    /// Where the pinned server puts the snapshot for this tool.
    pub mode: SnapshotMode,
    /// The projected accessibility tree.
    pub root: SnapshotNode,
}

/// Whether a tool returns the snapshot inline or through a written file.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotMode {
    /// Inline YAML in the result (`browser_snapshot`).
    Inline,
    /// A written `.yml` file the result links to (actions).
    File,
    /// No snapshot section.
    None,
}

/// A screenshot returned by the helper.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImageView {
    /// Media type (`image/png`, `image/jpeg`, `image/webp`).
    pub mime_type: String,
    /// Canonical base64 image data.
    pub base64: String,
    /// Encoded image width in device pixels.
    pub width: u32,
    /// Encoded image height in device pixels.
    pub height: u32,
    /// Encoded size in bytes.
    pub size_bytes: usize,
    /// What the screenshot covers (`viewport`, `fullPage`, `element`).
    pub kind: String,
}

/// One console entry the page produced.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleEntry {
    /// Console level (`log`, `warning`, `error`, `debug`).
    pub level: String,
    /// Message text.
    pub text: String,
    /// Source URL.
    #[serde(default)]
    pub url: String,
    /// Source line.
    #[serde(default)]
    pub line: u32,
    /// Source column.
    #[serde(default)]
    pub column: u32,
}

/// Console messages for the current page, including the entries this call
/// produced.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleSummary {
    /// Every entry recorded since the page loaded.
    #[serde(default)]
    pub entries: Vec<ConsoleEntry>,
    /// Entries produced since the previous call.
    #[serde(default)]
    pub fresh: Vec<ConsoleEntry>,
    /// 1-based first line of the fresh range in the console log.
    #[serde(default)]
    pub fresh_from: u32,
    /// 1-based last line of the fresh range in the console log.
    #[serde(default)]
    pub fresh_to: u32,
    /// Console error count.
    #[serde(default)]
    pub errors: u32,
    /// Console warning count.
    #[serde(default)]
    pub warnings: u32,
}

/// The structured result of one helper call.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostResult {
    /// `### Result` lines.
    #[serde(default)]
    pub results: Vec<String>,
    /// Generated Playwright code lines.
    #[serde(default)]
    pub code: Vec<String>,
    /// Open tabs.
    #[serde(default)]
    pub tabs: Vec<TabView>,
    /// Current page state.
    #[serde(default)]
    pub page: Option<PageView>,
    /// `### Modal state` lines.
    #[serde(default)]
    pub modal: Vec<String>,
    /// Snapshot payload.
    #[serde(default)]
    pub snapshot: Option<SnapshotView>,
    /// `### Events` lines.
    #[serde(default)]
    pub events: Vec<String>,
    /// Console summary for the current page.
    #[serde(default)]
    pub console: Option<ConsoleSummary>,
    /// Model-facing failure text; when set the call failed.
    #[serde(default)]
    pub error: Option<String>,
    /// Screenshot bytes.
    #[serde(default)]
    pub image: Option<ImageView>,
}

/// A running helper process.
#[derive(Debug)]
pub struct BrowserHost {
    config: BrowserHostConfig,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    pending: Arc<Mutex<BTreeMap<u64, oneshot::Sender<HelperReply>>>>,
    next_id: AtomicU64,
    call_timeout: Duration,
    closed: Mutex<Option<String>>,
}

/// The helper's answer to one request.
#[derive(Debug)]
enum HelperReply {
    Ok(Box<HostResult>),
    Err(String),
}

impl BrowserHost {
    /// Spawn the helper for one Session.
    pub async fn spawn(config: BrowserHostConfig) -> Result<Self, HostError> {
        config
            .browser
            .validate()
            .map_err(|message| HostError::new("BROWSER_INVALID_CONFIG", message))?;
        if !config.helper_script.is_file() {
            return Err(HostError::new(
                "BROWSER_HOST_UNAVAILABLE",
                format!(
                    "browser host helper is missing at {}",
                    config.helper_script.display()
                ),
            ));
        }
        if !config.node_executable.is_file() {
            return Err(HostError::new(
                "BROWSER_HOST_UNAVAILABLE",
                format!(
                    "node executable is missing at {}",
                    config.node_executable.display()
                ),
            ));
        }
        let mut command = Command::new(&config.node_executable);
        command
            .arg(&config.helper_script)
            .arg("--playwright-root")
            .arg(&config.playwright_root)
            .arg("--viewport")
            .arg(format!(
                "{}x{}",
                config.browser.viewport.width, config.browser.viewport.height
            ))
            .arg("--action-timeout")
            .arg(config.browser.action_timeout_ms.to_string())
            .arg("--navigation-timeout")
            .arg(config.browser.navigation_timeout_ms.to_string())
            .arg("--settle-timeout")
            .arg(config.browser.settle_timeout_ms.to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        match &config.browser.mode {
            BrowserMode::Launch => {
                // The oracle launches with `--isolated` so no browser profile is
                // written to disk.
                command.arg("--isolated");
                if config.browser.headless {
                    command.arg("--headless");
                }
                if let Some(executable) = &config.browser.executable_path {
                    command.arg("--executable-path").arg(executable);
                }
            }
            BrowserMode::Attach { endpoint } => {
                command.arg("--cdp-endpoint").arg(endpoint);
            }
        }
        let mut child = command.spawn().map_err(|error| {
            HostError::new(
                "BROWSER_HOST_UNAVAILABLE",
                format!("could not start the browser host: {error}"),
            )
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            HostError::new("BROWSER_HOST_UNAVAILABLE", "browser host has no stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            HostError::new("BROWSER_HOST_UNAVAILABLE", "browser host has no stdout")
        })?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    eprintln!("browser-host: {line}");
                }
            });
        }
        let pending: Arc<Mutex<BTreeMap<u64, oneshot::Sender<HelperReply>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let reader_pending = Arc::clone(&pending);
        tokio::spawn(async move {
            read_loop(stdout, reader_pending).await;
        });
        let timeout = config
            .browser
            .tool_call_timeout_ms
            .unwrap_or(DEFAULT_CALL_TIMEOUT_MS);
        Ok(Self {
            config,
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
            call_timeout: Duration::from_millis(timeout),
            closed: Mutex::new(None),
        })
    }

    /// The configuration this host was started with.
    #[must_use]
    pub fn config(&self) -> &BrowserHostConfig {
        &self.config
    }

    /// Call one tool. `cwd` is the invoking call's working directory; the helper
    /// resolves relative output paths against it.
    pub async fn call(
        &self,
        tool: &str,
        arguments: &serde_json::Value,
        cwd: &Path,
    ) -> Result<HostResult, HostError> {
        if let Some(reason) = self.closed.lock().await.clone() {
            return Err(HostError::new("BROWSER_HOST_EXITED", reason));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(id, sender);
        let request = serde_json::json!({
            "id": id,
            "method": "call",
            "tool": tool,
            "arguments": arguments,
            "cwd": cwd,
        });
        let mut line = serde_json::to_string(&request).map_err(|error| {
            HostError::new("BROWSER_HOST_PROTOCOL", format!("request: {error}"))
        })?;
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await.map_err(|error| {
                HostError::new(
                    "BROWSER_HOST_EXITED",
                    format!("browser host stdin closed: {error}"),
                )
            })?;
            stdin.flush().await.map_err(|error| {
                HostError::new(
                    "BROWSER_HOST_EXITED",
                    format!("browser host stdin closed: {error}"),
                )
            })?;
        }
        let reply = match tokio::time::timeout(self.call_timeout, receiver).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => {
                return Err(HostError::new(
                    "BROWSER_HOST_EXITED",
                    "browser host exited before answering",
                ));
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                self.terminate("browser host did not answer").await;
                return Err(HostError::new(
                    "BROWSER_HOST_TIMEOUT",
                    format!(
                        "browser host did not answer {} within {} ms",
                        tool,
                        self.call_timeout.as_millis()
                    ),
                ));
            }
        };
        match reply {
            HelperReply::Ok(result) => Ok(*result),
            HelperReply::Err(message) => Err(HostError::new("BROWSER_HOST_ERROR", message)),
        }
    }

    /// Stop the browser (the helper exits) and reap the process.
    pub async fn shutdown(&self) {
        if let Ok(mut stdin) = self.stdin.try_lock() {
            let _ = stdin
                .write_all(b"{\"id\":0,\"method\":\"shutdown\"}\n")
                .await;
            let _ = stdin.flush().await;
        }
        self.terminate("browser host shut down").await;
    }

    async fn terminate(&self, reason: &str) {
        {
            let mut closed = self.closed.lock().await;
            if closed.is_none() {
                *closed = Some(reason.to_owned());
            }
        }
        let mut pending = self.pending.lock().await;
        pending.clear();
        drop(pending);
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

/// Read helper replies until the pipe closes.
async fn read_loop(
    stdout: ChildStdout,
    pending: Arc<Mutex<BTreeMap<u64, oneshot::Sender<HelperReply>>>>,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            eprintln!("browser-host: unparsable reply: {line}");
            continue;
        };
        let Some(id) = value.get("id").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let sender = pending.lock().await.remove(&id);
        let Some(sender) = sender else { continue };
        let ok = value
            .get("ok")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if ok {
            let result = value
                .get("result")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            match serde_json::from_value::<HostResult>(result) {
                Ok(result) => {
                    let _ = sender.send(HelperReply::Ok(Box::new(result)));
                }
                Err(error) => {
                    let _ = sender.send(HelperReply::Err(format!(
                        "browser host returned an invalid result: {error}"
                    )));
                }
            }
        } else {
            let message = value
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("browser host call failed")
                .to_owned();
            let _ = sender.send(HelperReply::Err(message));
        }
    }
    let mut pending = pending.lock().await;
    for (_, sender) in std::mem::take(&mut *pending) {
        let _ = sender.send(HelperReply::Err(
            "browser host closed its output".to_owned(),
        ));
    }
}

impl From<BrowserSessionError> for HostError {
    fn from(error: BrowserSessionError) -> Self {
        Self::new(error.code, error.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_helper_reports_unavailable() {
        let config = BrowserHostConfig {
            node_executable: PathBuf::from("missing-node"),
            helper_script: PathBuf::from("missing-helper.mjs"),
            playwright_root: PathBuf::from("missing"),
            browser: BrowserConfig::launch_headless(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let error = runtime
            .block_on(BrowserHost::spawn(config))
            .expect_err("no helper");
        assert_eq!(error.code, "BROWSER_HOST_UNAVAILABLE");
        assert!(
            error
                .message
                .starts_with("browser host helper is missing at ")
        );
    }

    #[test]
    fn page_view_projects_into_page_state() {
        let view = PageView {
            url: "http://a/".to_owned(),
            title: Some("A".to_owned()),
            http_status: Some(404),
            status_text: Some("Not Found".to_owned()),
            crashed: false,
            console_errors: 1,
            console_warnings: 0,
        };
        let state: PageState = view.into();
        assert_eq!(
            state.lines(),
            vec![
                "- Page URL: http://a/",
                "- Page Title: A",
                "- HTTP status: 404 Not Found",
                "- Console: 1 errors, 0 warnings",
            ]
        );
    }
}
