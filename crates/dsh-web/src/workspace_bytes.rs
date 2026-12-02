//! The `workspaceFiles/readBytes` binary Remote method: one workspace file read
//! as raw bytes through the unary carrier.
//!
//! Ported from the pinned oracle's `@deepseek-ai/dsh-api/workspace-files`:
//!
//! ```text
//! workspaceFiles/readBytes
//!   args: { workspaceFileScopeId, path, options }
//!   value: { absolutePath, version, bytes?, offset, data: <bytes>, eof }
//! ```
//!
//! The value's `data` is `Uint8Array`, so the Gateway's runtime encoder replaces
//! it with `null` and returns the bytes out of band; the Connection carrier then
//! frames the whole answer as `multipart/form-data` with one `bytes-0` part and
//! the `metadata` part ([`crate::binary`]).
//!
//! ## Composition
//!
//! The method belongs to a controller this workspace has not ported (path
//! confinement, workspace roots, version tokens, and the `maxFileBytes` cap are
//! its responsibility). Until it is composed, the endpoint is *not exported*:
//! the dispatcher answers the oracle's
//! `gateway/invocation-unavailable` — `no active Remote method exports this
//! endpoint` — which is exactly what the oracle's gateway answers when the
//! workspace-files plugin is not mounted. The protocol shape (arguments, value
//! fields, binary framing) is implemented here; the read itself is delegated to
//! [`WorkspaceBytes`].

use crate::rpc::RpcFailure;
use crate::sessions::SessionFailure;
use serde_json::{Map, Value, json};

/// The binary read endpoint.
pub const READ_BYTES_ENDPOINT: &str = "workspaceFiles/readBytes";

/// One byte-window read request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceByteRequest {
    /// Session-scoped workspace identity the call addressed.
    pub scope_id: String,
    /// Absolute path, or a path relative to the workspace root.
    pub path: String,
    /// `{range?, baseFile?}` as the client supplied it.
    pub options: Value,
}

/// One read answer before binary framing: the JSON value with a `null`
/// placeholder at `data`, and the bytes that replace it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceByteValue {
    /// The value with `"data": null`.
    pub value: Value,
    /// The file bytes the placeholder stood for.
    pub bytes: Vec<u8>,
}

/// The workspace-files service this endpoint delegates to.
pub trait WorkspaceBytes: Send + Sync {
    /// Read one byte window of one workspace file.
    ///
    /// # Errors
    ///
    /// Returns the controller's failure, such as `workspace-file/too-large` or
    /// `gateway/lookup-not-found` for an unknown Session scope.
    fn read_bytes(
        &self,
        request: &WorkspaceByteRequest,
    ) -> Result<WorkspaceByteValue, SessionFailure>;
}

/// Decode the `workspaceFileScopeId`, `path`, and `options` fields.
///
/// An absent `options` reads as `{}` (the client always sends one).
///
/// # Errors
///
/// Returns the gateway's `gateway/arguments-invalid` diagnostic for a
/// non-string scope or path, or a non-object `options`.
pub fn decode_read_bytes(args: &Map<String, Value>) -> Result<WorkspaceByteRequest, RpcFailure> {
    let scope_id = required_string(args, "workspaceFileScopeId")?;
    let path = required_string(args, "path")?;
    let options = match args.get("options") {
        Some(Value::Object(_)) => args.get("options").cloned().unwrap_or(Value::Null),
        Some(_) => {
            return Err(RpcFailure::gateway(
                "gateway/arguments-invalid",
                READ_BYTES_ENDPOINT,
                "args field \"options\" must be a plain object",
            ));
        }
        None => json!({}),
    };
    Ok(WorkspaceByteRequest {
        scope_id,
        path,
        options,
    })
}

fn required_string(args: &Map<String, Value>, field: &str) -> Result<String, RpcFailure> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                READ_BYTES_ENDPOINT,
                &format!("args field {} must be a string", crate::rpc::quoted(field)),
            )
        })
}

/// Wrap one delegated answer for the binary carrier.
#[must_use]
pub fn framed(value: WorkspaceByteValue) -> (Value, Vec<crate::binary::BinaryAttachment>) {
    let attachment = crate::binary::BinaryAttachment::new(
        vec![crate::binary::PathSegment::key("data")],
        value.bytes,
    );
    (value.value, vec![attachment])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("object")
    }

    #[test]
    fn decodes_the_endpoint_arguments() {
        let request = decode_read_bytes(&args(json!({
            "workspaceFileScopeId": "s-1",
            "path": "large.bin",
            "options": { "range": { "offset": 7, "length": 8 } },
        })))
        .expect("decode");
        assert_eq!(request.scope_id, "s-1");
        assert_eq!(request.path, "large.bin");
        assert_eq!(request.options["range"]["offset"], 7);
        let request = decode_read_bytes(&args(json!({
            "workspaceFileScopeId": "s-1",
            "path": "f",
        })))
        .expect("options default");
        assert_eq!(request.options, json!({}));
    }

    #[test]
    fn rejects_malformed_arguments_with_the_gateway_diagnostic() {
        let failure = decode_read_bytes(&args(json!({ "path": "f" }))).expect_err("scope");
        assert_eq!(failure.code, "gateway/arguments-invalid");
        assert_eq!(
            failure.message,
            "typert gateway: workspaceFiles/readBytes: args field \"workspaceFileScopeId\" must be a string"
        );
        let failure = decode_read_bytes(&args(json!({
            "workspaceFileScopeId": "s",
            "path": "f",
            "options": [],
        })))
        .expect_err("options");
        assert_eq!(
            failure.message,
            "typert gateway: workspaceFiles/readBytes: args field \"options\" must be a plain object"
        );
    }

    #[test]
    fn frames_the_data_field_as_one_attachment() {
        let (value, attachments) = framed(WorkspaceByteValue {
            value: json!({ "offset": 0, "eof": true, "bytes": 3, "data": null }),
            bytes: vec![0, 128, 255],
        });
        assert_eq!(value["data"], Value::Null);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].bytes, vec![0, 128, 255]);
        assert_eq!(attachments[0].path_json(), json!(["data"]));
    }
}
