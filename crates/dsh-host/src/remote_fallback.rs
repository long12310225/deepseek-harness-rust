//! Remote fallback backed by the sidecar's Typert gateway.
//!
//! The Rust host owns the browser-facing Remote gateway but only declares the
//! namespaces it implements. Plugins running in the sidecar register additional
//! namespaces (Forge, context, and third-party packages); this adapter forwards
//! their unary calls to the sidecar so those menus and actions work.

use std::sync::Arc;

use async_trait::async_trait;
use dsh_plugin_bridge::PluginBridge;
use serde_json::Value;

/// Last-chance Remote dispatcher over one plugin bridge.
pub struct BridgeRemotes {
    bridge: Arc<PluginBridge>,
}

impl BridgeRemotes {
    /// Wrap the running bridge.
    #[must_use]
    pub fn new(bridge: Arc<PluginBridge>) -> Self {
        Self { bridge }
    }
}

impl std::fmt::Debug for BridgeRemotes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("BridgeRemotes").finish()
    }
}

#[async_trait]
impl dsh_web::RemoteFallback for BridgeRemotes {
    async fn invoke(
        &self,
        namespace: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, dsh_web::RpcFailure> {
        self.bridge
            .invoke_remote(namespace, method, args)
            .await
            .map_err(|error| {
                dsh_web::RpcFailure::gateway(
                    "gateway/invocation-unavailable",
                    &format!("{namespace}/{method}"),
                    &error.to_string(),
                )
            })
    }
}

/// Streaming Remote fallback over one plugin bridge.
pub struct BridgeRemoteStreams {
    bridge: Arc<PluginBridge>,
}

impl BridgeRemoteStreams {
    /// Wrap the running bridge.
    #[must_use]
    pub fn new(bridge: Arc<PluginBridge>) -> Self {
        Self { bridge }
    }
}

impl std::fmt::Debug for BridgeRemoteStreams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("BridgeRemoteStreams").finish()
    }
}

fn stream_error(stream_id: &str, code: &str, message: &str) -> Value {
    serde_json::json!({
        "type": "error",
        "streamId": stream_id,
        "error": dsh_web::RpcFailure::gateway(code, stream_id, message).to_wire(),
    })
}

impl dsh_web::RemoteStreams for BridgeRemoteStreams {
    fn open(
        &self,
        stream_id: &str,
        namespace: &str,
        method: &str,
        args: &Value,
        sender: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Result<tokio_util::sync::CancellationToken, dsh_web::RpcFailure> {
        let bridge = Arc::clone(&self.bridge);
        let stream = stream_id.to_owned();
        let namespace = namespace.to_owned();
        let method = method.to_owned();
        let args = args.clone();
        let cancellation = tokio_util::sync::CancellationToken::new();
        let task_cancellation = cancellation.clone();
        tokio::spawn(async move {
            let mut frames = bridge.remote_streams();
            if let Err(error) = bridge
                .open_remote_stream(&stream, &namespace, &method, &args)
                .await
            {
                let _ = sender.send(stream_error(
                    &stream,
                    "gateway/invocation-unavailable",
                    &error.to_string(),
                ));
                task_cancellation.cancel();
                return;
            }
            loop {
                tokio::select! {
                    () = task_cancellation.cancelled() => {
                        let _ = bridge.cancel_remote_stream(&stream).await;
                        break;
                    }
                    frame = frames.recv() => match frame {
                        Ok(frame) if frame.stream_id == stream => {
                            if let Some(value) = frame.value {
                                let _ = sender.send(serde_json::json!({
                                    "type": "item",
                                    "streamId": stream,
                                    "value": value,
                                }));
                            }
                            if let Some(error) = frame.error {
                                let _ = sender.send(serde_json::json!({
                                    "type": "error",
                                    "streamId": stream,
                                    "error": error,
                                }));
                                break;
                            }
                            if frame.done {
                                let _ = sender.send(serde_json::json!({
                                    "type": "end",
                                    "streamId": stream,
                                }));
                                break;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    },
                }
            }
        });
        Ok(cancellation)
    }

    fn cancel(&self, stream_id: &str) {
        let bridge = Arc::clone(&self.bridge);
        let stream = stream_id.to_owned();
        tokio::spawn(async move {
            let _ = bridge.cancel_remote_stream(&stream).await;
        });
    }
}

/// A local `forgePanel/follow` stream backed by the Rust Session and Git.
pub struct ForgePanelStreams {
    sessions: Arc<crate::LiveSessions>,
}

impl ForgePanelStreams {
    /// Follow Sessions from this source.
    #[must_use]
    pub fn new(sessions: Arc<crate::LiveSessions>) -> Self {
        Self { sessions }
    }
}

impl std::fmt::Debug for ForgePanelStreams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ForgePanelStreams").finish()
    }
}

fn panel_worktree() -> Value {
    serde_json::json!({
        "editable": false,
        "blocker": null,
        "namePrefix": "",
        "request": null,
        "created": null,
        "creation": null,
        "failure": null,
        "missing": null,
        "restoration": null,
        "waiting": null,
    })
}

async fn panel_state(cwd: Option<&str>) -> Value {
    let Some(cwd) = cwd else {
        return serde_json::json!({
            "directory": "",
            "checkout": { "state": "none" },
            "repository": null,
            "readiness": null,
            "changeRequests": [],
            "worktree": panel_worktree(),
            "local": null,
        });
    };
    let runner =
        dsh_workspace_changes::GitRunner::new("git", dsh_workspace_changes::GitLimits::default());
    let cwd_path = std::path::PathBuf::from(cwd);
    let command = |args: &[&str]| {
        args.iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
    };
    let run = |args: Vec<String>| {
        let options = dsh_workspace_changes::GitRunOptions::new(cwd_path.clone());
        let runner = runner.clone();
        async move { runner.run(&args, &options).await }
    };
    let root = match run(command(&["rev-parse", "--show-toplevel"])).await {
        Ok(result) if result.exit_code == Some(0) => result.stdout.trim().to_owned(),
        Ok(result) if result.exit_code == Some(128) => {
            return serde_json::json!({
                "directory": cwd,
                "checkout": { "state": "none" },
                "repository": null,
                "readiness": null,
                "changeRequests": [],
                "worktree": panel_worktree(),
                "local": null,
            });
        }
        Ok(result) => {
            return serde_json::json!({
                "directory": cwd,
                "checkout": { "state": "failed", "message": result.stderr.trim() },
                "repository": null,
                "readiness": null,
                "changeRequests": [],
                "worktree": panel_worktree(),
                "local": null,
            });
        }
        Err(error) => {
            return serde_json::json!({
                "directory": cwd,
                "checkout": { "state": "failed", "message": error.message },
                "repository": null,
                "readiness": null,
                "changeRequests": [],
                "worktree": panel_worktree(),
                "local": null,
            });
        }
    };
    let branch = run(command(&["rev-parse", "--abbrev-ref", "HEAD"]))
        .await
        .ok()
        .filter(|result| result.exit_code == Some(0))
        .map(|result| result.stdout.trim().to_owned())
        .filter(|branch| !branch.is_empty() && branch != "HEAD");
    let commit = run(command(&["rev-parse", "HEAD"]))
        .await
        .ok()
        .filter(|result| result.exit_code == Some(0))
        .map(|result| result.stdout.trim().to_owned())
        .filter(|commit| !commit.is_empty());
    let upstream = run(command(&["rev-parse", "--abbrev-ref", "@{u}"]))
        .await
        .ok()
        .filter(|result| result.exit_code == Some(0))
        .map(|result| result.stdout.trim().to_owned())
        .filter(|value| !value.is_empty() && value != "HEAD");
    let base_ref = match upstream {
        Some(upstream) => Some(upstream),
        None => {
            let mut found = None;
            for reference in ["origin/main", "origin/master"] {
                if run(command(&["rev-parse", "--verify", reference]))
                    .await
                    .is_ok_and(|result| result.exit_code == Some(0))
                {
                    found = Some(reference.to_owned());
                    break;
                }
            }
            found
        }
    };
    let base = match base_ref {
        Some(reference) => run(command(&["merge-base", "HEAD", &reference]))
            .await
            .ok()
            .filter(|result| result.exit_code == Some(0))
            .map(|result| result.stdout.trim().to_owned())
            .filter(|value| !value.is_empty()),
        None => None,
    };
    let local_base = base.or_else(|| commit.clone());
    let mut files = match &local_base {
        Some(base) => match run(command(&["diff", "--numstat", "-z", base])).await {
            Ok(result) if result.exit_code == Some(0) => {
                dsh_workspace_changes::parse_numstat(&result.stdout)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|entry| {
                        serde_json::json!({
                            "path": entry.path,
                            "additions": entry.added.max(0),
                            "deletions": entry.deleted.max(0),
                            "binary": entry.binary,
                        })
                    })
                    .collect::<Vec<_>>()
            }
            _ => Vec::new(),
        },
        None => Vec::new(),
    };
    // The branch scope includes untracked files; `git diff` does not.
    if let Ok(result) = run(command(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
    ]))
    .await
        && result.exit_code == Some(0)
    {
        for path in result.stdout.split('\0').filter(|path| !path.is_empty()) {
            let bytes = std::fs::read(std::path::Path::new(cwd).join(path)).unwrap_or_default();
            let binary = bytes.contains(&0);
            let additions = if binary {
                0
            } else {
                i64::try_from(bytes.iter().filter(|byte| **byte == b'\n').count())
                    .unwrap_or(i64::MAX)
                    + i64::from(!bytes.is_empty() && !bytes.ends_with(b"\n"))
            };
            files.push(serde_json::json!({
                "path": path,
                "additions": additions,
                "deletions": 0,
                "binary": binary,
            }));
        }
    }
    let local = local_base.map(|base| {
        serde_json::json!({
            "base": base,
            "files": files,
        })
    });
    serde_json::json!({
        "directory": cwd,
        "checkout": {
            "state": "ready",
            "checkout": {
                "root": root,
                "branch": branch,
                "linked": false,
                "commit": commit,
            },
        },
        "repository": null,
        "readiness": null,
        "changeRequests": [],
        "worktree": panel_worktree(),
        "local": local,
    })
}

impl dsh_web::RemoteStreams for ForgePanelStreams {
    fn open(
        &self,
        stream_id: &str,
        namespace: &str,
        method: &str,
        args: &Value,
        sender: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Result<tokio_util::sync::CancellationToken, dsh_web::RpcFailure> {
        if namespace != "forgePanel" {
            return Err(dsh_web::RpcFailure::gateway(
                "gateway/invocation-unavailable",
                &format!("{namespace}/{method}"),
                "not a local forgePanel stream",
            ));
        }
        let fixed = match method {
            "changeRequestStates" => Some(serde_json::json!({
                "type": "baseline",
                "states": [],
            })),
            "reviewLists" => Some(serde_json::json!({
                "hosts": [],
                "reading": false,
            })),
            "reviewCount" => Some(serde_json::json!({
                "reviewRequested": 0,
            })),
            _ => None,
        };
        if let Some(value) = fixed {
            let stream = stream_id.to_owned();
            let cancellation = tokio_util::sync::CancellationToken::new();
            let task_cancellation = cancellation.clone();
            tokio::spawn(async move {
                let _ = sender.send(serde_json::json!({
                    "type": "item",
                    "streamId": stream,
                    "value": value,
                }));
                task_cancellation.cancelled().await;
            });
            return Ok(cancellation);
        }
        if method != "follow" {
            return Err(dsh_web::RpcFailure::gateway(
                "gateway/invocation-unavailable",
                &format!("{namespace}/{method}"),
                "not a local forgePanel stream",
            ));
        }
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let sessions = Arc::clone(&self.sessions);
        let stream = stream_id.to_owned();
        let cancellation = tokio_util::sync::CancellationToken::new();
        let task_cancellation = cancellation.clone();
        tokio::spawn(async move {
            let cwd = dsh_web::SessionSource::artifact(&*sessions, &session_id)
                .ok()
                .and_then(|artifact| artifact.header.cwd);
            let send = |value: Value| {
                let _ = sender.send(serde_json::json!({
                    "type": "item",
                    "streamId": stream,
                    "value": value,
                }));
            };
            send(panel_state(cwd.as_deref()).await);
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                tokio::select! {
                    () = task_cancellation.cancelled() => break,
                    _ = interval.tick() => send(panel_state(cwd.as_deref()).await),
                }
            }
        });
        Ok(cancellation)
    }

    fn cancel(&self, _stream_id: &str) {}
}

/// Remote streams that prefer the local Forge panel and fall back to the sidecar.
pub struct CompositeRemoteStreams {
    forge: ForgePanelStreams,
    bridge: BridgeRemoteStreams,
}

impl CompositeRemoteStreams {
    /// Combine the local forge panel with sidecar-provided streams.
    #[must_use]
    pub fn new(forge: ForgePanelStreams, bridge: BridgeRemoteStreams) -> Self {
        Self { forge, bridge }
    }
}

impl std::fmt::Debug for CompositeRemoteStreams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("CompositeRemoteStreams").finish()
    }
}

impl dsh_web::RemoteStreams for CompositeRemoteStreams {
    fn open(
        &self,
        stream_id: &str,
        namespace: &str,
        method: &str,
        args: &Value,
        sender: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Result<tokio_util::sync::CancellationToken, dsh_web::RpcFailure> {
        if namespace == "forgePanel" && method == "follow" {
            return self.forge.open(stream_id, namespace, method, args, sender);
        }
        self.bridge.open(stream_id, namespace, method, args, sender)
    }

    fn cancel(&self, stream_id: &str) {
        self.forge.cancel(stream_id);
        self.bridge.cancel(stream_id);
    }
}

/// Official client-module `/plugins` assets served by the sidecar.
#[derive(Debug)]
pub struct BridgeClientAssets {
    bridge: Arc<PluginBridge>,
}

impl BridgeClientAssets {
    /// Wrap the running bridge.
    #[must_use]
    pub fn new(bridge: Arc<PluginBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl dsh_web::ClientAssetSource for BridgeClientAssets {
    async fn asset(
        &self,
        method: &str,
        url: &str,
        if_none_match: Option<&str>,
    ) -> Result<Option<dsh_web::ClientAsset>, String> {
        use base64::Engine as _;
        let value = self
            .bridge
            .client_asset(method, url, if_none_match)
            .await
            .map_err(|error| error.to_string())?;
        let status = value.get("status").and_then(Value::as_u64).unwrap_or(500);
        if status == 404 {
            return Ok(None);
        }
        let headers = value
            .get("headers")
            .and_then(Value::as_object)
            .map(|headers| {
                headers
                    .iter()
                    .filter_map(|(name, value)| {
                        value.as_str().map(|value| (name.clone(), value.to_owned()))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let body = value
            .get("body")
            .and_then(Value::as_str)
            .map(|body| {
                base64::engine::general_purpose::STANDARD
                    .decode(body)
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        Ok(Some(dsh_web::ClientAsset {
            status: u16::try_from(status).unwrap_or(500),
            headers,
            body,
        }))
    }
}

/// Convert sidecar index rows into the web host's injection type.
#[must_use]
pub fn index_injections(
    rows: &[dsh_plugin_bridge::IndexInjectionRow],
) -> Vec<dsh_web::IndexInjection> {
    fn placement(
        value: dsh_plugin_bridge::IndexInjectionPlacement,
    ) -> dsh_web::IndexInjectionPlacement {
        match value {
            dsh_plugin_bridge::IndexInjectionPlacement::Head => {
                dsh_web::IndexInjectionPlacement::Head
            }
            dsh_plugin_bridge::IndexInjectionPlacement::Body => {
                dsh_web::IndexInjectionPlacement::Body
            }
        }
    }
    rows.iter()
        .map(|row| match row {
            dsh_plugin_bridge::IndexInjectionRow::Global { name, value } => {
                dsh_web::IndexInjection::Global {
                    name: name.clone(),
                    value: value.clone(),
                }
            }
            dsh_plugin_bridge::IndexInjectionRow::Script {
                placement: at,
                text,
            } => dsh_web::IndexInjection::Script {
                placement: placement(*at),
                text: text.clone(),
            },
            dsh_plugin_bridge::IndexInjectionRow::ScriptSrc { placement: at, src } => {
                dsh_web::IndexInjection::ScriptSrc {
                    placement: placement(*at),
                    src: src.clone(),
                }
            }
            dsh_plugin_bridge::IndexInjectionRow::ScriptPreload { src } => {
                dsh_web::IndexInjection::ScriptPreload { src: src.clone() }
            }
            dsh_plugin_bridge::IndexInjectionRow::Style { text } => {
                dsh_web::IndexInjection::Style { text: text.clone() }
            }
        })
        .collect()
}

/// Live structured index rows from the sidecar.
#[derive(Debug)]
pub struct BridgeIndexInjections {
    bridge: Arc<PluginBridge>,
}

impl BridgeIndexInjections {
    /// Wrap the running bridge.
    #[must_use]
    pub fn new(bridge: Arc<PluginBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl dsh_web::IndexInjectionSource for BridgeIndexInjections {
    async fn rows(&self) -> Result<Vec<dsh_web::IndexInjection>, String> {
        let rows = self
            .bridge
            .client_index_injections()
            .await
            .map_err(|error| error.to_string())?;
        Ok(index_injections(&rows))
    }
}

/// Live boot-graph revision from the sidecar.
#[derive(Debug)]
pub struct BridgeBootRevision {
    bridge: Arc<PluginBridge>,
}

impl BridgeBootRevision {
    /// Wrap the running bridge.
    #[must_use]
    pub fn new(bridge: Arc<PluginBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl dsh_web::BootRevisionSource for BridgeBootRevision {
    async fn rev(&self) -> Result<String, String> {
        let graph = self
            .bridge
            .client_graph()
            .await
            .map_err(|error| error.to_string())?;
        graph
            .get("rev")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "client graph has no rev".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::panel_state;
    use std::path::Path;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?}");
    }

    fn git_output(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout)
            .expect("utf8")
            .trim()
            .to_owned()
    }

    #[tokio::test]
    async fn panel_state_counts_untracked_and_branch_changes() {
        let directory = tempfile::tempdir().expect("repo");
        let cwd = directory.path();
        git(cwd, &["init", "-q"]);
        git(cwd, &["config", "user.email", "test@example.com"]);
        git(cwd, &["config", "user.name", "Test"]);
        std::fs::write(cwd.join("tracked.txt"), "one\n").expect("tracked");
        git(cwd, &["add", "tracked.txt"]);
        git(cwd, &["commit", "-qm", "initial"]);
        let initial = git_output(cwd, &["rev-parse", "HEAD"]);
        git(cwd, &["update-ref", "refs/remotes/origin/main", &initial]);
        git(cwd, &["checkout", "-qb", "feature"]);
        std::fs::write(cwd.join("tracked.txt"), "one\ntwo\n").expect("committed edit");
        git(cwd, &["add", "tracked.txt"]);
        git(cwd, &["commit", "-qm", "feature"]);
        std::fs::write(cwd.join("tracked.txt"), "one\ntwo\nthree\n").expect("worktree edit");
        std::fs::write(cwd.join("new.txt"), "a\nb\n").expect("untracked");

        let state = panel_state(Some(cwd.to_str().expect("path"))).await;
        assert_eq!(state["checkout"]["state"], "ready");
        let files = state["local"]["files"].as_array().expect("files");
        assert_eq!(files.len(), 2);
        assert!(
            files
                .iter()
                .any(|file| file["path"] == "new.txt" && file["additions"] == 2)
        );
        let tracked = files
            .iter()
            .find(|file| file["path"] == "tracked.txt")
            .expect("tracked change");
        assert_eq!(tracked["additions"], 2);
    }
}
