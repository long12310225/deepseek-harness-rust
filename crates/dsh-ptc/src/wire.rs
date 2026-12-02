//! The newline-delimited JSON control channel shared by the host and its Node
//! evaluation process.
//!
//! Frame syntax is `birpc`'s, one JSON object per line:
//!
//! - call: `{"t":"q","i":"<id>","m":"<method>","a":[...]}`
//! - notification (call without a response): `{"t":"q","m":"<method>","a":[...]}`
//! - success: `{"t":"s","i":"<id>","r":<result>}`
//! - failure: `{"t":"s","i":"<id>","e":{"message":"<text>"}}`
//!
//! A peer resolves and collects errors by message only (`e` carries no stack or
//! name). Every message must start with `{`; anything else is a protocol failure
//! before dispatch.

/// Wire revision required before the host dispatches program code.
pub const PROGRAM_PROTOCOL_VERSION: u32 = 5;

/// One decoded control message.
#[derive(Clone, Debug, PartialEq)]
pub enum WireFrame {
    /// A request awaiting a response.
    Call {
        /// Caller-chosen correlation id.
        id: String,
        /// Method name.
        method: String,
        /// Positional arguments.
        args: Vec<serde_json::Value>,
    },
    /// A notification that takes no response.
    Notify {
        /// Method name.
        method: String,
        /// Positional arguments.
        args: Vec<serde_json::Value>,
    },
    /// A successful response.
    Response {
        /// The call it answers.
        id: String,
        /// The result value.
        result: serde_json::Value,
    },
    /// A rejected response.
    Error {
        /// The call it answers.
        id: String,
        /// The rejection text.
        message: String,
    },
    /// A message this peer does not handle; ignored, as `birpc` ignores unknown
    /// message kinds.
    Unknown,
}

/// A malformed control message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct WireError(pub String);

/// Encode one call frame as a complete line (trailing newline included).
#[must_use]
pub fn encode_call(id: &str, method: &str, args: &[serde_json::Value]) -> String {
    let frame = serde_json::json!({"t": "q", "i": id, "m": method, "a": args});
    format!("{frame}\n")
}

/// Encode one notification frame as a complete line.
#[must_use]
pub fn encode_notify(method: &str, args: &[serde_json::Value]) -> String {
    let frame = serde_json::json!({"t": "q", "m": method, "a": args});
    format!("{frame}\n")
}

/// Encode one success response as a complete line.
#[must_use]
pub fn encode_result(id: &str, result: &serde_json::Value) -> String {
    let frame = serde_json::json!({"t": "s", "i": id, "r": result});
    format!("{frame}\n")
}

/// Encode one failure response as a complete line.
#[must_use]
pub fn encode_error(id: &str, message: &str) -> String {
    let frame = serde_json::json!({"t": "s", "i": id, "e": {"message": message}});
    format!("{frame}\n")
}

/// Decode one control line without trusting the peer.
///
/// # Errors
///
/// Returns [`WireError`] when the line is not a JSON object beginning with `{`,
/// when a call has no string method or its arguments are not an array, or when a
/// response carries neither a result nor an error message.
pub fn decode(line: &str) -> Result<WireFrame, WireError> {
    if !line.starts_with('{') {
        return Err(WireError(
            "control message is not a JSON object; the Node bootstrap may be from another release"
                .to_owned(),
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(line)
        .map_err(|error| WireError(format!("invalid control message: {error}")))?;
    let Some(object) = parsed.as_object() else {
        return Err(WireError(
            "control message is not a JSON object; the Node bootstrap may be from another release"
                .to_owned(),
        ));
    };
    let Some(kind) = object.get("t").and_then(serde_json::Value::as_str) else {
        return Err(WireError(
            "invalid control message: missing type".to_owned(),
        ));
    };
    let args = match object.get("a") {
        None => Vec::new(),
        Some(value) => value.as_array().cloned().ok_or_else(|| {
            WireError("invalid control message: arguments must be an array".to_owned())
        })?,
    };
    let id = object
        .get("i")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    match kind {
        "q" => {
            let method = object
                .get("m")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    WireError("invalid control message: call without a method".to_owned())
                })?
                .to_owned();
            Ok(match id {
                Some(id) => WireFrame::Call { id, method, args },
                None => WireFrame::Notify { method, args },
            })
        }
        "s" => {
            let id = id.ok_or_else(|| {
                WireError("invalid control message: response without an id".to_owned())
            })?;
            if let Some(error) = object.get("e") {
                let message = error
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        WireError("invalid control message: error without a message".to_owned())
                    })?;
                return Ok(WireFrame::Error {
                    id,
                    message: message.to_owned(),
                });
            }
            let result = object.get("r").cloned().ok_or_else(|| {
                WireError("invalid control message: response without a result".to_owned())
            })?;
            Ok(WireFrame::Response { id, result })
        }
        _ => Ok(WireFrame::Unknown),
    }
}

/// Decode a program run result without trusting model-written control traffic.
///
/// # Errors
///
/// Returns the oracle's diagnostics — `invalid program result`, `invalid
/// terminal error` — when the envelope is malformed. A completion that is not
/// lossless JSON becomes an `invalid-output` failure instead of an error.
pub fn read_program_result(result: &serde_json::Value) -> Result<ProgramResult, WireError> {
    let Some(object) = result.as_object() else {
        return Err(WireError("invalid program result".to_owned()));
    };
    let truncated = match object.get("outputTruncated") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| WireError("invalid program result".to_owned()))?,
    };
    if let Some(error) = object.get("error") {
        let Some(error) = error.as_object() else {
            return Err(WireError("invalid terminal error".to_owned()));
        };
        let kind = error.get("kind").and_then(serde_json::Value::as_str);
        let message = error.get("message").and_then(serde_json::Value::as_str);
        let Some((kind, message)) = kind.zip(message) else {
            return Err(WireError("invalid terminal error".to_owned()));
        };
        if !matches!(kind, "exception" | "invalid-output" | "output-limit") {
            return Err(WireError("invalid terminal error".to_owned()));
        }
        return Ok(ProgramResult {
            value: None,
            output_truncated: truncated,
            error: Some(crate::types::PtcRunFailure::new(
                match kind {
                    "invalid-output" => crate::types::PtcFailureKind::InvalidOutput,
                    "output-limit" => crate::types::PtcFailureKind::OutputLimit,
                    _ => crate::types::PtcFailureKind::Exception,
                },
                message,
            )),
        });
    }
    let value = object.get("value").cloned();
    Ok(ProgramResult {
        value,
        output_truncated: truncated,
        error: None,
    })
}

/// A validated program completion or bounded failure.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramResult {
    /// The completion value, when the program returned one.
    pub value: Option<serde_json::Value>,
    /// Captured output or diagnostics were truncated.
    pub output_truncated: bool,
    /// The program's terminal failure.
    pub error: Option<crate::types::PtcRunFailure>,
}
