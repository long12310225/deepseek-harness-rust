//! The `dsh --profile sdk` app's command line and JSON-RPC framing.
//!
//! Mirrors `packages/bundle/sdk-app/src/index.ts` and
//! `packages/sdk/protocol/src/transport.ts` in the pinned oracle: a zero-option
//! command whose help starts no transport, and newline-delimited JSON-RPC 2.0
//! over stdio where malformed lines are ignored and handler failures become
//! `-32603` error frames.

#![forbid(unsafe_code)]

use crate::help::{SDK_HELP, SDK_MINIMAL_HELP};
use serde_json::{Map, Value, json};
use std::io::{self, Write};

/// Exit status commander uses for every usage diagnostic.
pub const USAGE_ERROR_EXIT: i32 = 1;

/// JSON-RPC internal error code used for every handler failure.
pub const INTERNAL_ERROR: i64 = -32603;

/// The applied parse outcome: serve, or an already-printed terminal outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdkParse {
    /// Serve the JSON-RPC runtime on stdio.
    Run,
    /// Help or a usage diagnostic was already written.
    Exit {
        /// Process exit code the caller must use.
        code: i32,
    },
}

/// Parse the SDK app's arguments.
///
/// The command declares no arguments, so any positional token is an excess
/// argument. `profile` selects the help text the command was registered under.
///
/// # Errors
///
/// Returns the sink's I/O error when writing help or diagnostics fails.
pub fn parse(
    argv: &[String],
    profile: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<SdkParse> {
    let help = if profile == "sdk-minimal" {
        SDK_MINIMAL_HELP
    } else {
        SDK_HELP
    };
    let mut operands: Vec<String> = Vec::new();
    let mut index = 0;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if argument == "--" {
            operands.extend(argv[index + 1..].iter().cloned());
            break;
        }
        if argument == "-h" || argument == "--help" {
            out.write_all(help.as_bytes())?;
            return Ok(SdkParse::Exit { code: 0 });
        }
        if argument.starts_with('-') && argument.len() > 1 && !crate::is_negative_number(argument) {
            writeln!(err, "error: unknown option '{argument}'")?;
            return Ok(SdkParse::Exit {
                code: USAGE_ERROR_EXIT,
            });
        }
        operands.push(argument.to_owned());
        index += 1;
    }
    if !operands.is_empty() {
        writeln!(
            err,
            "error: too many arguments. Expected 0 arguments but got {}: {}.",
            operands.len(),
            operands.join(", ")
        )?;
        return Ok(SdkParse::Exit {
            code: USAGE_ERROR_EXIT,
        });
    }
    Ok(SdkParse::Run)
}

/// One decoded newline-delimited JSON-RPC frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// A request: `id` and `method` are both present.
    Request {
        /// Caller-assigned JSON-RPC id.
        id: Value,
        /// Methods name.
        method: String,
        /// Normalized params object (non-object params collapse to `{}`).
        params: Map<String, Value>,
    },
    /// A response to an outbound request; this server sends none.
    Response {
        /// Correlated id.
        id: Value,
    },
    /// A notification: `method` alone.
    Notification {
        /// Methods name.
        method: String,
        /// Normalized params object.
        params: Map<String, Value>,
    },
    /// A malformed line or a frame this server ignores.
    Ignored,
}

/// Decode one line the way the oracle's line transport does.
#[must_use]
pub fn parse_frame(line: &str) -> Frame {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Frame::Ignored;
    }
    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
        return Frame::Ignored;
    };
    if !value.is_object() {
        return Frame::Ignored;
    }
    let id = value.get("id").cloned();
    let method = value.get("method").and_then(Value::as_str);
    let params = object_params(value.get("params"));
    match (id, method) {
        (Some(id), Some(method)) if is_id(&id) => Frame::Request {
            id,
            method: method.to_owned(),
            params,
        },
        (Some(id), None) if is_id(&id) => Frame::Response { id },
        (_, Some(method)) => Frame::Notification {
            method: method.to_owned(),
            params,
        },
        _ => Frame::Ignored,
    }
}

/// Whether a JSON value is a legal JSON-RPC id.
fn is_id(value: &Value) -> bool {
    value.is_string() || value.is_number()
}

/// Normalize `params` to a plain object, as the oracle does.
fn object_params(params: Option<&Value>) -> Map<String, Value> {
    match params {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

/// Build a JSON-RPC error response.
#[must_use]
pub fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Build a JSON-RPC success response.
#[must_use]
pub fn success_response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Build a server-to-client notification.
#[must_use]
pub fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// The message a method the server does not implement reports.
#[must_use]
pub fn unknown_method_message(method: &str) -> String {
    format!("unknown DeepSeek Harness SDK runtime method: {method}")
}

/// The message every method that needs the handshake reports before it.
pub const NOT_INITIALIZED: &str = "SDK server is not initialized";

/// Whether `method` is one this server implements.
#[must_use]
pub fn is_known_method(method: &str) -> bool {
    matches!(
        method,
        "initialize"
            | "session/prompt"
            | "session/query"
            | "session/resume"
            | "session/wait"
            | "session/working-directory/get"
            | "session/working-directory/set"
            | "shutdown"
    )
}

/// Whether `method` requires a completed `initialize` handshake.
#[must_use]
pub fn requires_initialize(method: &str) -> bool {
    matches!(
        method,
        "session/prompt"
            | "session/query"
            | "session/resume"
            | "session/working-directory/get"
            | "session/working-directory/set"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_rendered(argv: &[&str], profile: &str) -> (SdkParse, String, String) {
        let argv: Vec<String> = argv.iter().map(|value| (*value).to_owned()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let parsed = parse(&argv, profile, &mut out, &mut err).expect("parse");
        (
            parsed,
            String::from_utf8(out).expect("utf8"),
            String::from_utf8(err).expect("utf8"),
        )
    }

    #[test]
    fn help_matches_the_recorded_text() {
        let (parsed, out, err) = parse_rendered(&["--help"], "sdk");
        assert_eq!(parsed, SdkParse::Exit { code: 0 });
        assert_eq!(out, SDK_HELP);
        assert_eq!(err, "");

        let (parsed, out, _) = parse_rendered(&["--help"], "sdk-minimal");
        assert_eq!(parsed, SdkParse::Exit { code: 0 });
        assert_eq!(out, SDK_MINIMAL_HELP);
    }

    #[test]
    fn a_positional_argument_is_an_excess_argument() {
        let (parsed, out, err) = parse_rendered(&["extra"], "sdk");
        assert_eq!(parsed, SdkParse::Exit { code: 1 });
        assert_eq!(out, "");
        assert_eq!(
            err,
            "error: too many arguments. Expected 0 arguments but got 1: extra.\n"
        );
    }

    #[test]
    fn a_negative_number_is_an_excess_argument_not_an_option() {
        let (_, _, err) = parse_rendered(&["-1"], "sdk");
        assert_eq!(
            err,
            "error: too many arguments. Expected 0 arguments but got 1: -1.\n"
        );
    }

    #[test]
    fn malformed_lines_are_ignored() {
        assert_eq!(parse_frame("not json"), Frame::Ignored);
        assert_eq!(parse_frame(""), Frame::Ignored);
        assert_eq!(parse_frame("[1,2]"), Frame::Ignored);
        assert_eq!(parse_frame("42"), Frame::Ignored);
    }

    #[test]
    fn requests_responses_and_notifications_are_distinguished() {
        assert!(matches!(
            parse_frame("{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"shutdown\"}"),
            Frame::Request { method, .. } if method == "shutdown"
        ));
        assert!(matches!(
            parse_frame("{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}"),
            Frame::Response { .. }
        ));
        assert!(matches!(
            parse_frame("{\"jsonrpc\":\"2.0\",\"method\":\"session.event\"}"),
            Frame::Notification { method, .. } if method == "session.event"
        ));
        assert_eq!(parse_frame("{\"zebra\":1,\"apple\":2}"), Frame::Ignored);
    }

    #[test]
    fn error_frames_match_the_recorded_wire_format() {
        let id = json!(1);
        assert_eq!(
            error_response(&id, INTERNAL_ERROR, NOT_INITIALIZED).to_string(),
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"SDK server is not initialized\"}}"
        );
        assert_eq!(
            success_response(&json!(2), json!({})).to_string(),
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}"
        );
        assert_eq!(
            unknown_method_message("no/such/method"),
            "unknown DeepSeek Harness SDK runtime method: no/such/method"
        );
    }

    #[test]
    fn method_classification_matches_the_protocol() {
        assert!(is_known_method("initialize"));
        assert!(is_known_method("shutdown"));
        assert!(!is_known_method("no/such/method"));
        assert!(requires_initialize("session/prompt"));
        assert!(!requires_initialize("shutdown"));
        assert!(!requires_initialize("session/wait"));
    }
}
