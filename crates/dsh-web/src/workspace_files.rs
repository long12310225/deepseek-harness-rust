//! The text/listing/search half of the `workspaceFiles` Remote namespace.
//!
//! Ports `packages/api/workspace-files` `list`, `stat`, `read`, and `search`
//! (the binary `readBytes` lives in [`crate::workspace_bytes`]). A scope id
//! names a Session; the host resolves that Session's workspace root and the
//! source reads the filesystem behind it. Path confinement is the source's
//! responsibility (D-110).

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `workspaceFiles` text/listing/search methods this host implements.
pub const WORKSPACE_FILES_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "workspaceFiles/list",
        parameters: &["workspaceFileScopeId", "path"],
        required: &["workspaceFileScopeId", "path"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspaceFiles/stat",
        parameters: &["workspaceFileScopeId", "path"],
        required: &["workspaceFileScopeId", "path"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspaceFiles/read",
        parameters: &["workspaceFileScopeId", "path", "range"],
        required: &["workspaceFileScopeId", "path"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspaceFiles/search",
        parameters: &["workspaceFileScopeId", "request"],
        required: &["workspaceFileScopeId", "request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "workspaceFiles/changes",
        parameters: &["workspaceFileScopeId", "path"],
        required: &["workspaceFileScopeId", "path"],
        stream: true,
    },
];

/// Identity and freshness of one workspace file, without its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileStat {
    /// Absolute path in the filesystem's execution world.
    pub absolute_path: String,
    /// Opaque freshness token.
    pub version: String,
    /// Byte size when the backend reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// One page of a workspace text file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileText {
    /// Absolute path.
    pub absolute_path: String,
    /// Opaque freshness token.
    pub version: String,
    /// Byte size when the backend reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// First line of the page, as requested.
    pub offset: u64,
    /// Page lines joined by `\n`, without a terminator after the last one.
    pub text: String,
    /// How many lines the page holds.
    pub lines: u64,
    /// Whether the page includes the file's last line.
    pub eof: bool,
}

/// What one directory child resolves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceEntryType {
    /// A regular file.
    File,
    /// A directory (including a symlink to one).
    Directory,
    /// Anything else.
    Other,
}

/// One direct child of a listed workspace directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDirectoryEntry {
    /// Basename inside the listed directory.
    pub name: String,
    /// What the child resolves to.
    #[serde(rename = "type")]
    pub entry_type: WorkspaceEntryType,
    /// Byte size for a regular file whose backend reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// Direct children of one workspace directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDirectoryListing {
    /// Listed directory as a workspace-relative `/`-joined path (empty for the root).
    pub path: String,
    /// Direct children in stable name order.
    pub entries: Vec<WorkspaceDirectoryEntry>,
    /// Whether the entry cap dropped children.
    pub truncated: bool,
}

/// The line window one `read` returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct WorkspaceFileRange {
    /// First line (1-based); defaults to 1.
    pub offset: Option<u64>,
    /// Largest number of lines; defaults to the configured cap.
    pub limit: Option<u64>,
}

/// One workspace search request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileSearchRequest {
    /// Case-insensitive query; a `/` selects path matching.
    pub query: String,
    /// Literal exclusions (a name at any depth, or a workspace path).
    #[serde(default)]
    pub excluded_paths: Vec<String>,
    /// Whether dot entries are included.
    #[serde(default)]
    pub include_hidden: bool,
    /// Whether ignore rules apply.
    #[serde(default = "default_true")]
    pub respect_gitignore: bool,
}

fn default_true() -> bool {
    true
}

/// One workspace search match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileSearchMatch {
    /// `/`-joined path relative to the workspace root.
    pub path: String,
    /// What the entry resolves to.
    #[serde(rename = "type")]
    pub entry_type: WorkspaceEntryType,
}

/// One workspace search outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileSearchResult {
    /// Matching files and inferred ancestor directories.
    pub matches: Vec<WorkspaceFileSearchMatch>,
    /// Whether the result cap dropped matches.
    pub truncated: bool,
    /// Whether the file cap cut discovery short.
    pub incomplete: bool,
}

/// Current target metadata after one invalidation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkspaceFileChange {
    /// The target exists at the reported version.
    Present {
        /// Absolute target path.
        absolute_path: String,
        /// Opaque freshness token.
        version: String,
    },
    /// The target was observed gone.
    Absent {
        /// Absolute target path.
        absolute_path: String,
        /// Always true.
        absent: bool,
    },
}

/// One frame of a `workspaceFiles/changes` generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WorkspaceFileWatchFrame {
    /// The watcher initialized; changes follow.
    Ready,
    /// One target invalidation.
    Change {
        /// Current metadata or absence.
        change: WorkspaceFileChange,
    },
}

/// One open watch: frames and the token that stops the producer.
#[derive(Debug)]
pub struct WorkspaceFileWatch {
    /// Frames produced by the source.
    pub frames: tokio::sync::mpsc::Receiver<WorkspaceFileWatchFrame>,
    /// Stops the producing task.
    pub cancellation: tokio_util::sync::CancellationToken,
}

/// One workspace-file failure.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFileFailure {
    /// Stable wire code.
    pub code: String,
    /// Operator-facing message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl WorkspaceFileFailure {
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

impl From<WorkspaceFileFailure> for RpcFailure {
    fn from(failure: WorkspaceFileFailure) -> Self {
        RpcFailure::new(failure.code, failure.message, failure.details)
    }
}

/// The filesystem behind the `workspaceFiles` methods.
pub trait WorkspaceFilesSource: Send + Sync {
    /// List one directory level.
    ///
    /// # Errors
    ///
    /// Unknown scope, missing entry, or a non-directory target.
    fn list(
        &self,
        scope_id: &str,
        path: &str,
    ) -> Result<WorkspaceDirectoryListing, WorkspaceFileFailure>;

    /// Stat one regular file.
    ///
    /// # Errors
    ///
    /// Unknown scope or a missing entry.
    fn stat(&self, scope_id: &str, path: &str) -> Result<WorkspaceFileStat, WorkspaceFileFailure>;

    /// Read one page of a UTF-8 text file.
    ///
    /// # Errors
    ///
    /// Unknown scope, a missing file, a NUL-containing file, or an oversized
    /// page request.
    fn read(
        &self,
        scope_id: &str,
        path: &str,
        range: WorkspaceFileRange,
    ) -> Result<WorkspaceFileText, WorkspaceFileFailure>;

    /// Search the workspace for entries matching `request`.
    ///
    /// # Errors
    ///
    /// Unknown scope, a missing/non-directory root, or a blank query.
    fn search(
        &self,
        scope_id: &str,
        request: &WorkspaceFileSearchRequest,
    ) -> Result<WorkspaceFileSearchResult, WorkspaceFileFailure>;

    /// Open one target watch.
    ///
    /// # Errors
    ///
    /// Unknown scope, a missing target, or a watch the source cannot open.
    fn changes(
        &self,
        scope_id: &str,
        path: &str,
    ) -> Result<WorkspaceFileWatch, WorkspaceFileFailure>;
}

/// The `workspaceFiles` namespace with no source composed.
#[derive(Clone, Default)]
pub struct WorkspaceFilesApi {
    source: Option<Arc<dyn WorkspaceFilesSource>>,
}

impl std::fmt::Debug for WorkspaceFilesApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkspaceFilesApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl WorkspaceFilesApi {
    /// The namespace without a filesystem.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one source.
    #[must_use]
    pub fn new(source: Arc<dyn WorkspaceFilesSource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    fn source(&self, endpoint: &str) -> Result<&Arc<dyn WorkspaceFilesSource>, RpcFailure> {
        self.source.as_ref().ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )
        })
    }

    /// Dispatch one unary `workspaceFiles` endpoint.
    ///
    /// # Errors
    ///
    /// The argument, not-mounted, or source failure.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let Some(spec) = crate::rpc::find_method(endpoint) else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        let source = self.source(endpoint)?;
        let scope_id = required(args, spec, "workspaceFileScopeId")?;
        if endpoint == "workspaceFiles/search" {
            let request = decode_search(spec, args)?;
            if request.query.trim().is_empty() {
                return Err(RpcFailure::new(
                    "gateway/bad-request",
                    "query must not be blank",
                    json!({}),
                ));
            }
            let result = source
                .search(&scope_id, &request)
                .map_err(RpcFailure::from)?;
            return serde_json::to_value(result).map_err(internal);
        }
        let path = required(args, spec, "path")?;
        match endpoint {
            "workspaceFiles/list" => {
                let listing = source.list(&scope_id, &path).map_err(RpcFailure::from)?;
                serde_json::to_value(listing).map_err(internal)
            }
            "workspaceFiles/stat" => {
                let stat = source.stat(&scope_id, &path).map_err(RpcFailure::from)?;
                serde_json::to_value(stat).map_err(internal)
            }
            "workspaceFiles/read" => {
                let range = decode_range(spec, args)?;
                let text = source
                    .read(&scope_id, &path, range)
                    .map_err(RpcFailure::from)?;
                serde_json::to_value(text).map_err(internal)
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }
}

impl WorkspaceFilesApi {
    /// Open the `workspaceFiles/changes` stream and return its cancellation.
    ///
    /// # Errors
    ///
    /// The argument, not-mounted, or source failure.
    pub fn open_changes(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
        stream_id: &str,
        sender: &tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Result<tokio_util::sync::CancellationToken, RpcFailure> {
        let Some(spec) = crate::rpc::find_method(endpoint) else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        if !spec.stream {
            return Err(RpcFailure::gateway(
                "gateway/signature-invalid",
                endpoint,
                "unary Remote methods cannot be opened through the stream carrier",
            ));
        }
        let source = self.source(endpoint)?;
        let scope_id = required(args, spec, "workspaceFileScopeId")?;
        let path = required(args, spec, "path")?;
        let watch = source.changes(&scope_id, &path).map_err(RpcFailure::from)?;
        let stream_id = stream_id.to_owned();
        let sender = sender.clone();
        let WorkspaceFileWatch {
            mut frames,
            cancellation,
        } = watch;
        tokio::spawn(async move {
            while let Some(frame) = frames.recv().await {
                if sender
                    .send(json!({
                        "type": "item",
                        "streamId": stream_id,
                        "value": frame,
                    }))
                    .is_err()
                {
                    return;
                }
            }
            let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
        });
        Ok(cancellation)
    }
}

fn internal(error: serde_json::Error) -> RpcFailure {
    RpcFailure::new(
        "gateway/internal",
        format!("workspaceFiles: {error}"),
        json!({}),
    )
}

fn required(
    args: &Map<String, Value>,
    spec: &MethodSpec,
    field: &str,
) -> Result<String, RpcFailure> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                &format!("args field \"{field}\" must be a string"),
            )
        })
}

fn decode_range(
    spec: &MethodSpec,
    args: &Map<String, Value>,
) -> Result<WorkspaceFileRange, RpcFailure> {
    let Some(range) = args.get("range") else {
        return Ok(WorkspaceFileRange::default());
    };
    if range.is_null() {
        return Ok(WorkspaceFileRange::default());
    }
    let Some(range) = range.as_object() else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "args field \"range\" must be a plain object",
        ));
    };
    Ok(WorkspaceFileRange {
        offset: optional_count(spec, range, "offset")?,
        limit: optional_count(spec, range, "limit")?,
    })
}

fn decode_search(
    spec: &MethodSpec,
    args: &Map<String, Value>,
) -> Result<WorkspaceFileSearchRequest, RpcFailure> {
    let Some(request) = args.get("request") else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            "args field \"request\" is required",
        ));
    };
    serde_json::from_value(request.clone()).map_err(|error| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            &format!("args field \"request\" is malformed: {error}"),
        )
    })
}

fn optional_count(
    spec: &MethodSpec,
    range: &Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, RpcFailure> {
    match range.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                &format!("range field \"{field}\" must be a non-negative integer"),
            )
        }),
        Some(_) => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            &format!("range field \"{field}\" must be a non-negative integer"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl WorkspaceFilesSource for Fake {
        fn list(
            &self,
            scope_id: &str,
            path: &str,
        ) -> Result<WorkspaceDirectoryListing, WorkspaceFileFailure> {
            if scope_id != "s-1" {
                return Err(WorkspaceFileFailure::new(
                    "gateway/lookup-not-found",
                    "unknown scope",
                    json!({ "field": "workspaceFileScopeId" }),
                ));
            }
            Ok(WorkspaceDirectoryListing {
                path: path.to_owned(),
                entries: vec![WorkspaceDirectoryEntry {
                    name: "main.rs".to_owned(),
                    entry_type: WorkspaceEntryType::File,
                    size: Some(10),
                }],
                truncated: false,
            })
        }

        fn stat(
            &self,
            _scope_id: &str,
            path: &str,
        ) -> Result<WorkspaceFileStat, WorkspaceFileFailure> {
            if path == "missing" {
                return Err(WorkspaceFileFailure::new(
                    "workspace-file/not-found",
                    "no entry",
                    json!({ "path": path }),
                ));
            }
            Ok(WorkspaceFileStat {
                absolute_path: format!("/root/{path}"),
                version: "1:2".to_owned(),
                bytes: Some(10),
            })
        }

        fn read(
            &self,
            _scope_id: &str,
            path: &str,
            range: WorkspaceFileRange,
        ) -> Result<WorkspaceFileText, WorkspaceFileFailure> {
            if path == "binary" {
                return Err(WorkspaceFileFailure::new(
                    "workspace-file/not-text",
                    "contains NUL",
                    json!({ "path": path }),
                ));
            }
            Ok(WorkspaceFileText {
                absolute_path: format!("/root/{path}"),
                version: "1:2".to_owned(),
                bytes: Some(10),
                offset: range.offset.unwrap_or(1),
                text: "hi".to_owned(),
                lines: 1,
                eof: true,
            })
        }

        fn search(
            &self,
            _scope_id: &str,
            request: &WorkspaceFileSearchRequest,
        ) -> Result<WorkspaceFileSearchResult, WorkspaceFileFailure> {
            Ok(WorkspaceFileSearchResult {
                matches: vec![WorkspaceFileSearchMatch {
                    path: format!("src/{}", request.query),
                    entry_type: WorkspaceEntryType::File,
                }],
                truncated: false,
                incomplete: false,
            })
        }

        fn changes(
            &self,
            _scope_id: &str,
            _path: &str,
        ) -> Result<WorkspaceFileWatch, WorkspaceFileFailure> {
            let (sender, frames) = tokio::sync::mpsc::channel(4);
            let _ = sender.try_send(WorkspaceFileWatchFrame::Ready);
            Ok(WorkspaceFileWatch {
                frames,
                cancellation: tokio_util::sync::CancellationToken::new(),
            })
        }
    }

    fn api() -> WorkspaceFilesApi {
        WorkspaceFilesApi::new(Arc::new(Fake))
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn serves_listing_stat_and_text() {
        let api = api();
        let listing = api
            .call(
                "workspaceFiles/list",
                &args(json!({ "workspaceFileScopeId": "s-1", "path": "" })),
            )
            .expect("list");
        assert_eq!(listing["entries"][0]["name"], "main.rs");
        assert_eq!(listing["entries"][0]["type"], "file");
        assert_eq!(listing["entries"][0]["size"], 10);

        let stat = api
            .call(
                "workspaceFiles/stat",
                &args(json!({ "workspaceFileScopeId": "s-1", "path": "src/main.rs" })),
            )
            .expect("stat");
        assert_eq!(stat["absolutePath"], "/root/src/main.rs");
        assert_eq!(stat["version"], "1:2");

        let text = api
            .call(
                "workspaceFiles/read",
                &args(json!({
                    "workspaceFileScopeId": "s-1",
                    "path": "src/main.rs",
                    "range": { "offset": 3, "limit": 10 },
                })),
            )
            .expect("read");
        assert_eq!(text["offset"], 3);
        assert_eq!(text["text"], "hi");
        assert_eq!(text["eof"], true);
    }

    #[test]
    fn searches_with_the_request_envelope() {
        let api = api();
        let result = api
            .call(
                "workspaceFiles/search",
                &args(json!({
                    "workspaceFileScopeId": "s-1",
                    "request": {
                        "query": "main.rs",
                        "excludedPaths": ["target"],
                        "includeHidden": true,
                        "respectGitignore": false,
                    },
                })),
            )
            .expect("search");
        assert_eq!(result["matches"][0]["path"], "src/main.rs");
        assert_eq!(result["matches"][0]["type"], "file");
        assert_eq!(result["truncated"], false);
        assert_eq!(result["incomplete"], false);
    }

    #[test]
    fn maps_source_failures_and_validates_arguments() {
        let api = api();
        let missing = api
            .call(
                "workspaceFiles/stat",
                &args(json!({ "workspaceFileScopeId": "s-1", "path": "missing" })),
            )
            .expect_err("not found");
        assert_eq!(missing.code, "workspace-file/not-found");
        let unknown_scope = api
            .call(
                "workspaceFiles/list",
                &args(json!({ "workspaceFileScopeId": "other", "path": "" })),
            )
            .expect_err("unknown scope");
        assert_eq!(unknown_scope.code, "gateway/lookup-not-found");
        let binary = api
            .call(
                "workspaceFiles/read",
                &args(json!({ "workspaceFileScopeId": "s-1", "path": "binary" })),
            )
            .expect_err("binary");
        assert_eq!(binary.code, "workspace-file/not-text");
        let bad_range = api
            .call(
                "workspaceFiles/read",
                &args(json!({
                    "workspaceFileScopeId": "s-1",
                    "path": "x",
                    "range": { "offset": "one" },
                })),
            )
            .expect_err("bad range");
        assert_eq!(bad_range.code, "gateway/arguments-invalid");
        let blank_query = api
            .call(
                "workspaceFiles/search",
                &args(json!({
                    "workspaceFileScopeId": "s-1",
                    "request": { "query": "   " },
                })),
            )
            .expect_err("blank query");
        assert_eq!(blank_query.code, "gateway/bad-request");
    }

    #[test]
    fn the_namespace_without_a_source_is_unavailable() {
        let api = WorkspaceFilesApi::unavailable();
        let error = api
            .call(
                "workspaceFiles/list",
                &args(json!({ "workspaceFileScopeId": "s-1", "path": "" })),
            )
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
