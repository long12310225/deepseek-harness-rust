//! The `fileUploads` Remote namespace (verbatim files).
//!
//! Ports `packages/client/file-upload`: `upload(agentId, {data, name?})` decodes
//! canonical base64, stores the bytes content-addressed, and returns a
//! Session-scoped receipt plus a durable [`FileAttachmentRef`]. Prompt content
//! then references the receipt; [`FileUploadsApi::resolve`] turns it into the
//! durable ref before the Session log is appended.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `fileUploads` namespace method this host implements.
pub const FILE_UPLOADS_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "fileUploads/upload",
    parameters: &["agentId", "request"],
    required: &["agentId", "request"],
    stream: false,
}];

/// One upload failure.
#[derive(Clone, Debug, PartialEq)]
pub struct FileUploadFailure {
    /// Stable wire code.
    pub code: String,
    /// Operator-facing message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl FileUploadFailure {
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

impl From<FileUploadFailure> for RpcFailure {
    fn from(failure: FileUploadFailure) -> Self {
        RpcFailure::new(failure.code, failure.message, failure.details)
    }
}

/// The attachment store behind `fileUploads/upload` and prompt admission.
pub trait FileUploadsSource: Send + Sync {
    /// Store one encoded upload and stage it under `agent_id`.
    ///
    /// # Errors
    ///
    /// The payload is malformed or the bytes cannot be stored.
    fn upload(
        &self,
        agent_id: &str,
        request: &Map<String, Value>,
    ) -> Result<Value, FileUploadFailure>;

    /// The durable file reference one receipt names, when it belongs to the
    /// same Agent.
    fn resolve(&self, agent_id: &str, receipt_id: &str) -> Option<Value>;

    /// Read one stored object by attachment id, when the store has it.
    fn read(&self, _attachment_id: &str) -> Option<Vec<u8>> {
        None
    }
}

/// The `fileUploads` namespace with no store composed.
#[derive(Clone, Default)]
pub struct FileUploadsApi {
    source: Option<Arc<dyn FileUploadsSource>>,
}

impl std::fmt::Debug for FileUploadsApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FileUploadsApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl FileUploadsApi {
    /// The namespace without a store.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one store.
    #[must_use]
    pub fn new(source: Arc<dyn FileUploadsSource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    /// Dispatch `fileUploads/upload`.
    ///
    /// # Errors
    ///
    /// The argument, not-mounted, or store failure.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        if endpoint != "fileUploads/upload" {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        }
        let spec = crate::rpc::find_method(endpoint).expect("declared");
        let Some(source) = &self.source else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        let agent_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                "args field \"agentId\" must be a string",
            )
        })?;
        let request = args
            .get("request")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    "args field \"request\" must be a plain object",
                )
            })?;
        source.upload(agent_id, request).map_err(RpcFailure::from)
    }

    /// Read one stored object by attachment id.
    #[must_use]
    pub fn read(&self, attachment_id: &str) -> Option<Vec<u8>> {
        self.source
            .as_ref()
            .and_then(|source| source.read(attachment_id))
    }

    /// Resolve one staged receipt for prompt admission.
    #[must_use]
    pub fn resolve(&self, agent_id: &str, receipt_id: &str) -> Option<Value> {
        self.source
            .as_ref()
            .and_then(|source| source.resolve(agent_id, receipt_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fake;

    impl FileUploadsSource for Fake {
        fn upload(
            &self,
            agent_id: &str,
            request: &Map<String, Value>,
        ) -> Result<Value, FileUploadFailure> {
            if agent_id != "s-1" {
                return Err(FileUploadFailure::new(
                    "gateway/lookup-not-found",
                    "unknown agent",
                    json!({ "field": "agentId" }),
                ));
            }
            if request.get("data").and_then(Value::as_str) != Some("aGk=") {
                return Err(FileUploadFailure::new(
                    "gateway/bad-request",
                    "data must be canonical base64",
                    json!({}),
                ));
            }
            Ok(json!({
                "receiptId": "r-1",
                "file": {
                    "attachmentId": "abc",
                    "name": "a.txt",
                    "bytes": 2,
                },
            }))
        }

        fn resolve(&self, agent_id: &str, receipt_id: &str) -> Option<Value> {
            (agent_id == "s-1" && receipt_id == "r-1")
                .then(|| json!({ "attachmentId": "abc", "name": "a.txt", "bytes": 2 }))
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn uploads_and_resolves_a_staged_receipt() {
        let api = FileUploadsApi::new(Arc::new(Fake));
        let value = api
            .call(
                "fileUploads/upload",
                &args(json!({
                    "agentId": "s-1",
                    "request": { "data": "aGk=", "name": "a.txt" },
                })),
            )
            .expect("upload");
        assert_eq!(value["receiptId"], "r-1");
        assert_eq!(value["file"]["attachmentId"], "abc");
        assert_eq!(api.resolve("s-1", "r-1").expect("resolve")["bytes"], 2);
        assert!(api.resolve("other", "r-1").is_none());
        assert!(api.resolve("s-1", "missing").is_none());
    }

    #[test]
    fn maps_failures_and_validates_arguments() {
        let api = FileUploadsApi::new(Arc::new(Fake));
        let bad = api
            .call(
                "fileUploads/upload",
                &args(json!({ "agentId": "s-1", "request": { "data": "!!" } })),
            )
            .expect_err("bad data");
        assert_eq!(bad.code, "gateway/bad-request");
        let unknown = api
            .call(
                "fileUploads/upload",
                &args(json!({ "agentId": "other", "request": { "data": "aGk=" } })),
            )
            .expect_err("unknown");
        assert_eq!(unknown.code, "gateway/lookup-not-found");
        let missing = api
            .call("fileUploads/upload", &args(json!({ "agentId": "s-1" })))
            .expect_err("missing request");
        assert_eq!(missing.code, "gateway/arguments-invalid");
        let unavailable = FileUploadsApi::unavailable();
        let error = unavailable
            .call(
                "fileUploads/upload",
                &args(json!({ "agentId": "s-1", "request": { "data": "aGk=" } })),
            )
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
