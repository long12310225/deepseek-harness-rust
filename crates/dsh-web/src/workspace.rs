//! The `workspace` Remote namespace.
//!
//! Ports `packages/api/workspace-controller`: create/resolve over a canonical
//! directory, rename/delete/order, the registry-global archive and pin sets,
//! Session membership order, and the reconnect-safe `follow` baseline +
//! increments. The durable registry lives behind [`WorkspaceSource`] (the host
//! implementation is `dsh_host::workspace::WorkspaceStore`); this module owns
//! the wire contract and argument validation.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `workspace` namespace methods this host implements.
pub const WORKSPACE_NAMESPACE_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "workspace/initializeDefault",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/create",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/rename",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/delete",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/insertBefore",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/insertSessionBefore",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/archiveSession",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/unarchiveSession",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/archiveAllSessions",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/pinSession",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/unpinSession",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspace/follow",
        parameters: &[],
        required: &[],
        stream: true,
    },
];

/// One durable Workspace projected for browser consumers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceView {
    /// Stable registry identity.
    pub workspace_id: String,
    /// Canonical host directory path.
    pub path: String,
    /// User-visible title.
    pub title: String,
    /// Sessions accounted to this Workspace in manual order.
    pub session_ids: Vec<String>,
    /// ISO-8601 creation instant.
    pub created_at: String,
    /// ISO-8601 last-mutation instant.
    pub updated_at: String,
}

/// Complete reconnect baseline for Workspace browser state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBaseline {
    /// Workspaces in registry display order.
    pub items: Vec<WorkspaceView>,
    /// Registry-global archive set.
    pub archived_session_ids: Vec<String>,
    /// Registry-global pin set, most recently pinned first.
    pub pinned_session_ids: Vec<String>,
}

/// One workspace command failure.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFailure {
    /// Stable wire code.
    pub code: String,
    /// Operator-facing message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl WorkspaceFailure {
    /// Build one typed failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }
}

impl From<WorkspaceFailure> for RpcFailure {
    fn from(failure: WorkspaceFailure) -> Self {
        RpcFailure::new(failure.code, failure.message, failure.details)
    }
}

/// The durable Workspace registry behind the namespace.
pub trait WorkspaceSource: Send + Sync {
    /// The complete reconnect baseline.
    fn baseline(&self) -> WorkspaceBaseline;

    /// Create the default Workspace when its directory exists.
    ///
    /// # Errors
    ///
    /// The registry could not read or register the default directory.
    fn initialize_default(&self) -> Result<Option<WorkspaceView>, WorkspaceFailure> {
        Ok(None)
    }

    /// Create or idempotently resolve one Workspace over an existing directory.
    ///
    /// # Errors
    ///
    /// The canonical-path or directory failure.
    fn create(&self, path: &str) -> Result<(WorkspaceView, bool), WorkspaceFailure>;

    /// Rename one Workspace.
    ///
    /// # Errors
    ///
    /// Unknown Workspace or duplicate title.
    fn rename(&self, workspace_id: &str, title: &str) -> Result<WorkspaceView, WorkspaceFailure>;

    /// Delete one registration.
    ///
    /// # Errors
    ///
    /// Unknown Workspace.
    fn delete(&self, workspace_id: &str) -> Result<(), WorkspaceFailure>;

    /// Move one Workspace within the display order.
    ///
    /// # Errors
    ///
    /// Unknown moved Workspace or anchor.
    fn insert_before(
        &self,
        workspace_id: &str,
        before_workspace_id: Option<&str>,
    ) -> Result<Vec<String>, WorkspaceFailure>;

    /// Move one accounted Session within a Workspace.
    ///
    /// # Errors
    ///
    /// Unknown Workspace or unaccounted Session/anchor.
    fn insert_session_before(
        &self,
        workspace_id: &str,
        session_id: &str,
        before_session_id: Option<&str>,
    ) -> Result<WorkspaceView, WorkspaceFailure>;

    /// Archive one known Session.
    ///
    /// # Errors
    ///
    /// Unknown Session.
    fn archive_session(
        &self,
        session_id: &str,
        stop_activity: bool,
    ) -> Result<Vec<String>, WorkspaceFailure>;

    /// Restore one archived Session idempotently.
    ///
    /// # Errors
    ///
    /// A storage failure.
    fn unarchive_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure>;

    /// Archive every unarchived Session accounted to one Workspace.
    ///
    /// # Errors
    ///
    /// Unknown Workspace or a storage failure.
    fn archive_all_sessions(
        &self,
        workspace_id: &str,
    ) -> Result<Option<Vec<String>>, WorkspaceFailure>;

    /// Pin one unarchived Session.
    ///
    /// # Errors
    ///
    /// Unknown or archived Session.
    fn pin_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure>;

    /// Unpin one Session idempotently.
    ///
    /// # Errors
    ///
    /// A storage failure.
    fn unpin_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure>;

    /// Attach one Session whose cwd canonicalizes to the Workspace path.
    ///
    /// # Errors
    ///
    /// Unknown Workspace or a cwd mismatch.
    fn attach_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        cwd: &str,
    ) -> Result<(), WorkspaceFailure>;

    /// The canonical directory of one Workspace.
    fn path_of(&self, workspace_id: &str) -> Option<String>;

    /// Subscribe to ordered increments after a baseline.
    fn subscribe(&self) -> broadcast::Receiver<Value>;
}

/// The `workspace` namespace with no registry composed.
#[derive(Clone, Default)]
pub struct WorkspaceApi {
    source: Option<Arc<dyn WorkspaceSource>>,
}

impl std::fmt::Debug for WorkspaceApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkspaceApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl WorkspaceApi {
    /// The namespace without a registry.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one registry.
    #[must_use]
    pub fn new(source: Arc<dyn WorkspaceSource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    fn source(&self, endpoint: &str) -> Result<&Arc<dyn WorkspaceSource>, RpcFailure> {
        self.source.as_ref().ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )
        })
    }

    /// The canonical directory of one Workspace, when mounted.
    #[must_use]
    pub fn path_of(&self, workspace_id: &str) -> Option<String> {
        self.source
            .as_ref()
            .and_then(|source| source.path_of(workspace_id))
    }

    /// Attach one Session to a Workspace.
    ///
    /// # Errors
    ///
    /// Unknown Workspace or a cwd mismatch.
    pub fn attach_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        cwd: &str,
    ) -> Result<(), WorkspaceFailure> {
        let Some(source) = &self.source else {
            return Err(WorkspaceFailure::new(
                "gateway/invocation-unavailable",
                "no Workspace registry is composed",
                json!({}),
            ));
        };
        source.attach_session(workspace_id, session_id, cwd)
    }

    /// Dispatch one unary `workspace` endpoint.
    ///
    /// # Errors
    ///
    /// The argument, registry, or command failure.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let Some(spec) = crate::rpc::find_method(endpoint) else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        let source = self.source(endpoint)?;
        if endpoint == "workspace/initializeDefault" {
            let workspace = source.initialize_default().map_err(RpcFailure::from)?;
            return Ok(match workspace {
                Some(workspace) => json!({ "workspace": workspace }),
                None => Value::Null,
            });
        }
        let request = request_object(spec, args)?;
        match endpoint {
            "workspace/create" => {
                let path = request_string(spec, &request, "path")?;
                let (workspace, created) = source.create(&path).map_err(RpcFailure::from)?;
                Ok(json!({ "workspace": workspace, "created": created }))
            }
            "workspace/rename" => {
                let workspace_id = request_string(spec, &request, "workspaceId")?;
                let title = request_string(spec, &request, "title")?;
                let trimmed = title.trim();
                if trimmed.is_empty() {
                    return Err(RpcFailure::new(
                        "gateway/bad-request",
                        "Workspace rename requires a non-blank title",
                        json!({}),
                    ));
                }
                let workspace = source
                    .rename(&workspace_id, trimmed)
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "workspace": workspace }))
            }
            "workspace/delete" => {
                let workspace_id = request_string(spec, &request, "workspaceId")?;
                source.delete(&workspace_id).map_err(RpcFailure::from)?;
                Ok(json!({ "deleted": true }))
            }
            "workspace/insertBefore" => {
                let workspace_id = request_string(spec, &request, "workspaceId")?;
                let before = optional_request_string(spec, &request, "beforeWorkspaceId")?;
                let workspace_ids = source
                    .insert_before(&workspace_id, before.as_deref())
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "workspaceIds": workspace_ids }))
            }
            "workspace/insertSessionBefore" => {
                let workspace_id = request_string(spec, &request, "workspaceId")?;
                let session_id = request_string(spec, &request, "sessionId")?;
                let before = optional_request_string(spec, &request, "beforeSessionId")?;
                let workspace = source
                    .insert_session_before(&workspace_id, &session_id, before.as_deref())
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "workspace": workspace }))
            }
            "workspace/archiveSession" => {
                let session_id = request_string(spec, &request, "sessionId")?;
                let stop = request
                    .get("stopActivity")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let archived = source
                    .archive_session(&session_id, stop)
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "archivedSessionIds": archived }))
            }
            "workspace/unarchiveSession" => {
                let session_id = request_string(spec, &request, "sessionId")?;
                let archived = source
                    .unarchive_session(&session_id)
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "archivedSessionIds": archived }))
            }
            "workspace/archiveAllSessions" => {
                let workspace_id = request_string(spec, &request, "workspaceId")?;
                let newly = source
                    .archive_all_sessions(&workspace_id)
                    .map_err(RpcFailure::from)?
                    .ok_or_else(|| {
                        RpcFailure::new(
                            "workspace/not-found",
                            format!("Workspace \"{workspace_id}\" not found"),
                            json!({ "workspaceId": workspace_id }),
                        )
                    })?;
                let baseline = source.baseline();
                Ok(json!({
                    "archivedSessionIds": baseline.archived_session_ids,
                    "newlyArchivedSessionIds": newly,
                }))
            }
            "workspace/pinSession" => {
                let session_id = request_string(spec, &request, "sessionId")?;
                let pinned = source.pin_session(&session_id).map_err(RpcFailure::from)?;
                Ok(json!({ "pinnedSessionIds": pinned }))
            }
            "workspace/unpinSession" => {
                let session_id = request_string(spec, &request, "sessionId")?;
                let pinned = source
                    .unpin_session(&session_id)
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "pinnedSessionIds": pinned }))
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Open the `workspace/follow` stream and return its cancellation token.
    ///
    /// # Errors
    ///
    /// The not-mounted diagnostic.
    pub fn open_follow(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> Result<CancellationToken, RpcFailure> {
        let source = self.source("workspace/follow")?.clone();
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        tokio::spawn(async move {
            let mut receiver = source.subscribe();
            let baseline = source.baseline();
            if send_item(
                &sender,
                &stream_id,
                json!({ "type": "baseline", "value": baseline }),
            )
            .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        send_end(&sender, &stream_id);
                        return;
                    }
                    notice = receiver.recv() => {
                        match notice {
                            Ok(increment) => {
                                if send_item(&sender, &stream_id, increment).is_err() {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let replacement = source.baseline();
                                if send_item(
                                    &sender,
                                    &stream_id,
                                    json!({ "type": "replace", "value": replacement }),
                                )
                                .is_err()
                                {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                send_end(&sender, &stream_id);
                                return;
                            }
                        }
                    }
                }
            }
        });
        Ok(cancellation)
    }
}

fn send_item(
    sender: &mpsc::UnboundedSender<Value>,
    stream_id: &str,
    value: Value,
) -> Result<(), ()> {
    sender
        .send(json!({ "type": "item", "streamId": stream_id, "value": value }))
        .map_err(|_| ())
}

fn send_end(sender: &mpsc::UnboundedSender<Value>, stream_id: &str) {
    let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
}

fn request_object(
    spec: &MethodSpec,
    args: &Map<String, Value>,
) -> Result<Map<String, Value>, RpcFailure> {
    let Some(request) = args.get("request") else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "args field \"request\" is required",
        ));
    };
    request.as_object().cloned().ok_or_else(|| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "args field \"request\" must be a plain object",
        )
    })
}

fn request_string(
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
                &format!("request field \"{field}\" must be a string"),
            )
        })
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        baseline: Mutex<WorkspaceBaseline>,
        sender: broadcast::Sender<Value>,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            let (sender, _) = broadcast::channel(8);
            Arc::new(Self {
                baseline: Mutex::new(WorkspaceBaseline::default()),
                sender,
            })
        }
    }

    impl WorkspaceSource for Fake {
        fn baseline(&self) -> WorkspaceBaseline {
            self.baseline.lock().unwrap().clone()
        }

        fn initialize_default(&self) -> Result<Option<WorkspaceView>, WorkspaceFailure> {
            Ok(None)
        }

        fn create(&self, path: &str) -> Result<(WorkspaceView, bool), WorkspaceFailure> {
            if path == "/relative" {
                return Err(WorkspaceFailure::new(
                    "workspace/invalid-path",
                    "not fully qualified",
                    json!({ "path": path }),
                ));
            }
            let view = WorkspaceView {
                workspace_id: "ws-1".to_owned(),
                path: path.to_owned(),
                title: "project".to_owned(),
                session_ids: Vec::new(),
                created_at: "2026-01-01T00:00:00.000Z".to_owned(),
                updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
            };
            self.baseline.lock().unwrap().items.push(view.clone());
            let _ = self
                .sender
                .send(json!({ "type": "upsert", "workspace": view }));
            Ok((view, true))
        }

        fn rename(
            &self,
            workspace_id: &str,
            title: &str,
        ) -> Result<WorkspaceView, WorkspaceFailure> {
            if workspace_id != "ws-1" {
                return Err(WorkspaceFailure::new(
                    "workspace/not-found",
                    "missing",
                    json!({ "workspaceId": workspace_id }),
                ));
            }
            if title == "taken" {
                return Err(WorkspaceFailure::new(
                    "workspace/name-conflict",
                    "duplicate",
                    json!({ "name": title }),
                ));
            }
            let mut baseline = self.baseline.lock().unwrap();
            let view = baseline.items.first_mut().expect("item");
            view.title = title.to_owned();
            Ok(view.clone())
        }

        fn delete(&self, _workspace_id: &str) -> Result<(), WorkspaceFailure> {
            Ok(())
        }

        fn insert_before(
            &self,
            _workspace_id: &str,
            _before_workspace_id: Option<&str>,
        ) -> Result<Vec<String>, WorkspaceFailure> {
            Ok(vec!["ws-1".to_owned()])
        }

        fn insert_session_before(
            &self,
            _workspace_id: &str,
            _session_id: &str,
            _before_session_id: Option<&str>,
        ) -> Result<WorkspaceView, WorkspaceFailure> {
            Ok(self.baseline.lock().unwrap().items[0].clone())
        }

        fn archive_session(
            &self,
            session_id: &str,
            _stop_activity: bool,
        ) -> Result<Vec<String>, WorkspaceFailure> {
            Ok(vec![session_id.to_owned()])
        }

        fn unarchive_session(&self, _session_id: &str) -> Result<Vec<String>, WorkspaceFailure> {
            Ok(Vec::new())
        }

        fn archive_all_sessions(
            &self,
            workspace_id: &str,
        ) -> Result<Option<Vec<String>>, WorkspaceFailure> {
            if workspace_id != "ws-1" {
                return Ok(None);
            }
            Ok(Some(vec!["s-1".to_owned()]))
        }

        fn pin_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure> {
            Ok(vec![session_id.to_owned()])
        }

        fn unpin_session(&self, _session_id: &str) -> Result<Vec<String>, WorkspaceFailure> {
            Ok(Vec::new())
        }

        fn attach_session(
            &self,
            _workspace_id: &str,
            _session_id: &str,
            _cwd: &str,
        ) -> Result<(), WorkspaceFailure> {
            Ok(())
        }

        fn path_of(&self, workspace_id: &str) -> Option<String> {
            (workspace_id == "ws-1").then(|| "/home/user/project".to_owned())
        }

        fn subscribe(&self) -> broadcast::Receiver<Value> {
            self.sender.subscribe()
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn creates_and_renames_through_the_request_envelope() {
        let api = WorkspaceApi::new(Fake::new());
        let created = api
            .call(
                "workspace/create",
                &args(json!({ "request": { "path": "/home/user/project" } })),
            )
            .expect("create");
        assert_eq!(created["created"], true);
        assert_eq!(created["workspace"]["workspaceId"], "ws-1");
        let renamed = api
            .call(
                "workspace/rename",
                &args(json!({ "request": { "workspaceId": "ws-1", "title": "new" } })),
            )
            .expect("rename");
        assert_eq!(renamed["workspace"]["title"], "new");
    }

    #[test]
    fn initialize_default_without_a_directory_is_null() {
        let api = WorkspaceApi::new(Fake::new());
        let value = api
            .call("workspace/initializeDefault", &args(json!({})))
            .expect("init");
        assert_eq!(value, Value::Null);
    }

    #[test]
    fn maps_typed_failures_and_validates_arguments() {
        let api = WorkspaceApi::new(Fake::new());
        let invalid = api
            .call(
                "workspace/create",
                &args(json!({ "request": { "path": "/relative" } })),
            )
            .expect_err("invalid");
        assert_eq!(invalid.code, "workspace/invalid-path");
        let blank = api
            .call(
                "workspace/rename",
                &args(json!({ "request": { "workspaceId": "ws-1", "title": "  " } })),
            )
            .expect_err("blank");
        assert_eq!(blank.code, "gateway/bad-request");
        let missing = api
            .call("workspace/create", &args(json!({})))
            .expect_err("missing request");
        assert_eq!(missing.code, "gateway/arguments-invalid");
    }

    #[tokio::test]
    async fn follow_sends_a_baseline_then_increments_then_ends() {
        let fake = Fake::new();
        fake.create("/home/user/project").expect("seed");
        let api = WorkspaceApi::new(fake.clone() as Arc<dyn WorkspaceSource>);
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = api.open_follow("stream-1", &sender).expect("open");

        let baseline = receiver.recv().await.expect("baseline frame");
        assert_eq!(baseline["type"], "item");
        assert_eq!(baseline["value"]["type"], "baseline");
        assert_eq!(
            baseline["value"]["value"]["items"][0]["workspaceId"],
            "ws-1"
        );

        fake.create("/home/user/other").expect("second");
        let increment = receiver.recv().await.expect("increment frame");
        assert_eq!(increment["value"]["type"], "upsert");

        cancellation.cancel();
        let end = receiver.recv().await.expect("end frame");
        assert_eq!(end["type"], "end");
    }

    #[test]
    fn unknown_endpoint_is_unavailable() {
        let api = WorkspaceApi::new(Fake::new());
        let error = api
            .call("workspace/nope", &args(json!({})))
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }

    #[test]
    fn the_namespace_without_a_registry_is_unavailable() {
        let api = WorkspaceApi::unavailable();
        let error = api
            .call(
                "workspace/create",
                &args(json!({ "request": { "path": "/x" } })),
            )
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
        assert!(api.path_of("ws-1").is_none());
    }
}
