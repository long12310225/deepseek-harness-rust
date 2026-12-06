//! The `fileReferences` Remote namespace.
//!
//! Ports `packages/api/session-controller/src/file-references.ts` and the
//! local provider in `packages/context/file-reference-local`: `list(agentId,
//! query)` returns path-only candidates inside the Agent's working directory,
//! `@`-completion style. An `agentId` is the Session identity this host can
//! resolve to a cwd.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `fileReferences` namespace method this host implements.
pub const FILE_REFERENCES_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "fileReferences/list",
    parameters: &["agentId", "query"],
    required: &["agentId", "query"],
    stream: false,
}];

/// One path-only completion candidate inside an Agent workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReferenceCandidate {
    /// User-facing path accepted by normal prompts and filesystem tools.
    pub path: String,
    /// Directories keep completion open; files finish the mention.
    pub kind: FileReferenceKind,
}

/// What one candidate resolves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileReferenceKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
}

/// One file-reference failure.
#[derive(Clone, Debug, PartialEq)]
pub struct FileReferenceFailure {
    /// Stable wire code.
    pub code: String,
    /// Operator-facing message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl FileReferenceFailure {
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

impl From<FileReferenceFailure> for RpcFailure {
    fn from(failure: FileReferenceFailure) -> Self {
        RpcFailure::new(failure.code, failure.message, failure.details)
    }
}

/// The workspace index behind `fileReferences/list`.
pub trait FileReferencesSource: Send + Sync {
    /// Rank candidates for one `@` query inside the Agent's workspace.
    ///
    /// # Errors
    ///
    /// An unknown Agent or an unreadable workspace root.
    fn list(
        &self,
        agent_id: &str,
        query: &str,
    ) -> Result<Vec<FileReferenceCandidate>, FileReferenceFailure>;
}

/// The `fileReferences` namespace with no source composed.
#[derive(Clone, Default)]
pub struct FileReferencesApi {
    source: Option<Arc<dyn FileReferencesSource>>,
}

impl std::fmt::Debug for FileReferencesApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FileReferencesApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl FileReferencesApi {
    /// The namespace without a source.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one source.
    #[must_use]
    pub fn new(source: Arc<dyn FileReferencesSource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    /// Dispatch `fileReferences/list`.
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
        if endpoint != "fileReferences/list" {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        }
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
        let query = args.get("query").and_then(Value::as_str).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                spec.endpoint,
                "args field \"query\" must be a string",
            )
        })?;
        let candidates = source.list(agent_id, query).map_err(RpcFailure::from)?;
        serde_json::to_value(candidates).map_err(|error| {
            RpcFailure::new(
                "gateway/internal",
                format!("fileReferences: {error}"),
                json!({}),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl FileReferencesSource for Fake {
        fn list(
            &self,
            agent_id: &str,
            query: &str,
        ) -> Result<Vec<FileReferenceCandidate>, FileReferenceFailure> {
            if agent_id != "s-1" {
                return Err(FileReferenceFailure::new(
                    "gateway/lookup-not-found",
                    "unknown agent",
                    json!({ "field": "agentId" }),
                ));
            }
            Ok(vec![FileReferenceCandidate {
                path: format!("src/{query}"),
                kind: FileReferenceKind::File,
            }])
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn serves_candidates_with_the_wire_names() {
        let api = FileReferencesApi::new(Arc::new(Fake));
        let value = api
            .call(
                "fileReferences/list",
                &args(json!({ "agentId": "s-1", "query": "main" })),
            )
            .expect("list");
        assert_eq!(value, json!([{ "path": "src/main", "kind": "file" }]));
    }

    #[test]
    fn maps_unknown_agents_and_validates_arguments() {
        let api = FileReferencesApi::new(Arc::new(Fake));
        let unknown = api
            .call(
                "fileReferences/list",
                &args(json!({ "agentId": "other", "query": "" })),
            )
            .expect_err("unknown");
        assert_eq!(unknown.code, "gateway/lookup-not-found");
        assert_eq!(unknown.details, json!({ "field": "agentId" }));
        let missing = api
            .call("fileReferences/list", &args(json!({ "agentId": "s-1" })))
            .expect_err("missing query");
        assert_eq!(missing.code, "gateway/arguments-invalid");
    }

    #[test]
    fn the_namespace_without_a_source_is_unavailable() {
        let api = FileReferencesApi::unavailable();
        let error = api
            .call(
                "fileReferences/list",
                &args(json!({ "agentId": "s-1", "query": "" })),
            )
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
