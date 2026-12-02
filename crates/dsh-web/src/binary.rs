//! Binary Remote results: the out-of-band byte table and its
//! `multipart/form-data` framing.
//!
//! Ported from the pinned oracle at three layers that share one wire contract:
//!
//! * `@deepseek-ai/dsh-api-gateway` (`encodeRpcResult` / `encodeRuntimeResult`)
//!   walks a handler's return value, replaces every `Uint8Array` with `null`,
//!   and records the byte value under the JSON path it occupied;
//! * `@deepseek-ai/dsh-client-connection` (`fullResponse`) frames a successful
//!   result that carries at least one such value as `multipart/form-data`: one
//!   `bytes-<index>` part per value and a final `metadata` part holding the
//!   ordinary `server-response` envelope plus the attachment table;
//! * the same package's browser reader (`parseBinaryResponse`) rebuilds the
//!   value from that table.
//!
//! A result with no byte value, every failure, and every stream frame stays
//! `application/json`; only the unary success carrier can be multipart.
//!
//! The attachment table is `{"path": [...], "codec": "bytes", "part": "bytes-0"}`
//! — `codec` is the only codec the oracle emits, and `part` names the multipart
//! field that carries the bytes. Path segments are JSON object keys or array
//! indices, so the codec never reserves a field name: `metadata`, `files`,
//! `constructor`, and dotted keys are ordinary names.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Prefix of the multipart field that carries one attachment's bytes.
pub const BINARY_PART_PREFIX: &str = "bytes-";

/// Multipart field carrying the JSON envelope and the attachment table.
pub const METADATA_PART: &str = "metadata";

/// The only attachment codec the oracle emits.
pub const BYTES_CODEC: &str = "bytes";

/// Media type of a framed binary response, before its boundary parameter.
pub const MULTIPART_CONTENT_TYPE: &str = "multipart/form-data";

/// One step of the JSON path a byte value occupied in the handler's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathSegment {
    /// An object member.
    Key(String),
    /// An array index.
    Index(usize),
}

impl PathSegment {
    /// Brand one object-member step.
    #[must_use]
    pub fn key(key: impl Into<String>) -> Self {
        Self::Key(key.into())
    }

    /// The JSON form of this step: a string key or a number.
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Key(key) => Value::String(key.clone()),
            Self::Index(index) => json!(index),
        }
    }
}

/// One byte value separated from a successful result for transport framing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryAttachment {
    /// Result-relative path occupied by the attachment's `null` placeholder.
    pub path: Vec<PathSegment>,
    /// Byte view carried outside the JSON metadata.
    pub bytes: Vec<u8>,
}

impl BinaryAttachment {
    /// Separate one byte value at `path` from the JSON metadata.
    #[must_use]
    pub fn new(path: Vec<PathSegment>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            path,
            bytes: bytes.into(),
        }
    }

    /// The attachment's JSON path array.
    #[must_use]
    pub fn path_json(&self) -> Value {
        Value::Array(self.path.iter().map(PathSegment::to_json).collect())
    }
}

/// One framed binary response ready to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultipartBody {
    /// `content-type` value carrying the chosen boundary.
    pub content_type: String,
    /// Complete response body.
    pub body: Vec<u8>,
}

/// Build the `metadata` envelope of a framed result.
///
/// This is the oracle's `{...body, attachments}` spread: the ordinary
/// `server-response` envelope plus the attachment table, in that order.
#[must_use]
pub fn binary_metadata(rpc_id: &str, value: &Value, attachments: &[BinaryAttachment]) -> Value {
    let table: Vec<Value> = attachments
        .iter()
        .enumerate()
        .map(|(index, attachment)| {
            json!({
                "path": attachment.path_json(),
                "codec": BYTES_CODEC,
                "part": format!("{BINARY_PART_PREFIX}{index}"),
            })
        })
        .collect();
    json!({
        "type": "server-response",
        "rpcId": rpc_id,
        "result": { "ok": true, "value": value },
        "attachments": table,
    })
}

/// Render one framed binary response with an explicit boundary.
///
/// The field order matches the oracle's `FormData`: every byte part in
/// attachment order, then the metadata part. A string field is written without
/// a part `content-type` and a `Blob` field with the binary default, exactly as
/// the browser's `FormData` serializer writes them.
#[must_use]
pub fn frame_multipart(
    metadata: &Value,
    attachments: &[BinaryAttachment],
    boundary: &str,
) -> MultipartBody {
    let mut body = Vec::new();
    for (index, attachment) in attachments.iter().enumerate() {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{BINARY_PART_PREFIX}{index}\"\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(&attachment.bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{METADATA_PART}\"\r\n").as_bytes(),
    );
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(metadata.to_string().as_bytes());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    MultipartBody {
        content_type: format!("{MULTIPART_CONTENT_TYPE}; boundary={boundary}"),
        body,
    }
}

/// Frame one binary response, minting a process-local boundary.
#[must_use]
pub fn render_multipart(metadata: &Value, attachments: &[BinaryAttachment]) -> MultipartBody {
    frame_multipart(metadata, attachments, &random_boundary())
}

/// A boundary no attachment body is assumed to avoid.
///
/// The oracle relies on the platform `FormData` serializer's own random
/// boundary; the port mints the same shape from a process-seeded digest so it
/// needs no extra dependency.
#[must_use]
pub fn random_boundary() -> String {
    let mut seed = Sha256::new();
    seed.update(format!("{:?}", std::collections::hash_map::RandomState::new()).as_bytes());
    seed.update(std::process::id().to_le_bytes());
    seed.update(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
            .to_le_bytes(),
    );
    let digest = seed.finalize();
    let mut boundary = String::from("dsh-");
    for byte in &digest[..16] {
        boundary.push_str(&format!("{byte:02x}"));
    }
    boundary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_pins_the_oracle_attachment_table() {
        let attachments = vec![
            BinaryAttachment::new(vec![PathSegment::key("data")], vec![0, 128, 255]),
            BinaryAttachment::new(
                vec![
                    PathSegment::key("files"),
                    PathSegment::Index(0),
                    PathSegment::key("content"),
                ],
                Vec::new(),
            ),
        ];
        let metadata = binary_metadata("rpc-1", &json!({ "data": null }), &attachments);
        assert_eq!(
            metadata,
            json!({
                "type": "server-response",
                "rpcId": "rpc-1",
                "result": { "ok": true, "value": { "data": null } },
                "attachments": [
                    { "path": ["data"], "codec": "bytes", "part": "bytes-0" },
                    { "path": ["files", 0, "content"], "codec": "bytes", "part": "bytes-1" },
                ],
            })
        );
    }

    #[test]
    fn frames_every_byte_part_before_the_metadata_part() {
        let attachments = vec![
            BinaryAttachment::new(vec![PathSegment::key("data")], vec![0, 128, 255]),
            BinaryAttachment::new(vec![PathSegment::key("empty")], Vec::new()),
        ];
        let metadata = binary_metadata("rpc-1", &json!({ "data": null }), &attachments);
        let framed = frame_multipart(&metadata, &attachments, "dsh-test");
        assert_eq!(
            framed.content_type,
            "multipart/form-data; boundary=dsh-test"
        );
        let mut expected: Vec<u8> = Vec::new();
        expected.extend_from_slice(
            b"--dsh-test\r\nContent-Disposition: form-data; name=\"bytes-0\"\r\n\
              Content-Type: application/octet-stream\r\n\r\n",
        );
        expected.extend_from_slice(&[0, 128, 255]);
        expected.extend_from_slice(
            b"\r\n--dsh-test\r\nContent-Disposition: form-data; name=\"bytes-1\"\r\n\
              Content-Type: application/octet-stream\r\n\r\n",
        );
        expected.extend_from_slice(
            b"\r\n--dsh-test\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n",
        );
        expected.extend_from_slice(metadata.to_string().as_bytes());
        expected.extend_from_slice(b"\r\n--dsh-test--\r\n");
        assert_eq!(framed.body, expected);
    }

    #[test]
    fn boundaries_are_random_and_shaped_like_a_serializer_boundary() {
        let first = random_boundary();
        let second = random_boundary();
        assert!(first.starts_with("dsh-"));
        assert_eq!(first.len(), 4 + 32);
        assert_ne!(first, second);
    }
}
