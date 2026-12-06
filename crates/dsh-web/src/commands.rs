//! The `commands` Remote namespace.
//!
//! Ports `packages/interaction/commands`: `list(agentId)` returns the effective
//! name-sorted descriptors and `execute(agentId, line, submittedAttachments)`
//! parses a slash line, dispatches the handler, and returns
//! `{commandId, result}`. The Rust host has no command registry of its own; the
//! sidecar's plugin commands are the source (D-124).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `commands` namespace methods this host implements.
pub const COMMANDS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "commands/list",
        parameters: &["agentId"],
        required: &["agentId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "commands/execute",
        parameters: &["agentId", "line", "submittedAttachments"],
        required: &["agentId", "line"],
        stream: false,
    },
];

/// One command failure.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandFailure {
    /// Stable wire code.
    pub code: String,
    /// Operator-facing message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl CommandFailure {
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

impl From<CommandFailure> for RpcFailure {
    fn from(failure: CommandFailure) -> Self {
        RpcFailure::new(failure.code, failure.message, failure.details)
    }
}

/// The command registry behind the namespace.
#[async_trait]
pub trait CommandSource: Send + Sync {
    /// Name-sorted effective descriptors.
    fn list(&self) -> Vec<Value>;

    /// Dispatch one parsed command.
    ///
    /// # Errors
    ///
    /// A handler failure or an unavailable registry.
    async fn execute(&self, name: &str, raw_input: &str) -> Result<Value, CommandFailure>;
}

/// The `commands` namespace with no registry composed.
#[derive(Clone, Default)]
pub struct CommandsApi {
    source: Option<Arc<dyn CommandSource>>,
}

impl std::fmt::Debug for CommandsApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CommandsApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl CommandsApi {
    /// The namespace without a registry.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one registry.
    #[must_use]
    pub fn new(source: Arc<dyn CommandSource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    fn source(&self, endpoint: &str) -> Result<&Arc<dyn CommandSource>, RpcFailure> {
        self.source.as_ref().ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )
        })
    }

    /// Dispatch one `commands` endpoint.
    ///
    /// # Errors
    ///
    /// The argument, not-mounted, or command failure.
    pub async fn call(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(spec) = crate::rpc::find_method(endpoint) else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        let source = self.source(endpoint)?;
        let _agent_id = required(args, spec, "agentId")?;
        if endpoint == "commands/list" {
            return Ok(Value::Array(source.list()));
        }
        let line = required(args, spec, "line")?;
        match args.get("submittedAttachments") {
            None | Some(Value::Null) => {}
            Some(Value::Array(parts)) if parts.is_empty() => {}
            Some(Value::Array(_)) => {
                return Err(RpcFailure::new(
                    "gateway/bad-request",
                    "command attachments are not supported by this Host yet",
                    json!({}),
                ));
            }
            Some(_) => {
                return Err(RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    spec.endpoint,
                    "args field \"submittedAttachments\" must be an array",
                ));
            }
        }
        let Some((name, raw_input)) = parse_command(&line) else {
            return Ok(Value::Null);
        };
        let result = source
            .execute(&name, &raw_input)
            .await
            .map_err(RpcFailure::from)?;
        let result = normalize_result(result);
        Ok(json!({
            "commandId": uuid::Uuid::new_v4().to_string(),
            "result": result,
        }))
    }
}

/// Parse `/name rest` into `(name, rawInput)`; non-slash input is `None`.
#[must_use]
pub fn parse_command(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next()?.trim();
    if name.is_empty() {
        return None;
    }
    let raw_input = parts.next().unwrap_or("").trim_start().to_owned();
    Some((name.to_owned(), raw_input))
}

fn normalize_result(value: Value) -> Value {
    match value {
        Value::Object(object) if object.contains_key("kind") => Value::Object(object),
        Value::Null => json!({ "kind": "success" }),
        other => json!({ "kind": "success", "text": other.to_string() }),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    #[async_trait]
    impl CommandSource for Fake {
        fn list(&self) -> Vec<Value> {
            vec![json!({ "name": "compact", "description": "Compact the session" })]
        }

        async fn execute(&self, name: &str, raw_input: &str) -> Result<Value, CommandFailure> {
            if name == "missing" {
                return Err(CommandFailure::new(
                    "commands/not-found",
                    "unknown command",
                    json!({ "name": name }),
                ));
            }
            Ok(json!({ "kind": "success", "text": raw_input }))
        }
    }

    fn api() -> CommandsApi {
        CommandsApi::new(Arc::new(Fake))
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[tokio::test]
    async fn lists_descriptors_and_executes_a_slash_line() {
        let list = api()
            .call("commands/list", &args(json!({ "agentId": "s-1" })))
            .await
            .expect("list");
        assert_eq!(list[0]["name"], "compact");
        let executed = api()
            .call(
                "commands/execute",
                &args(json!({ "agentId": "s-1", "line": "/compact keep notes" })),
            )
            .await
            .expect("execute");
        assert_eq!(executed["result"]["kind"], "success");
        assert_eq!(executed["result"]["text"], "keep notes");
        assert!(executed["commandId"].as_str().is_some());
    }

    #[tokio::test]
    async fn non_slash_lines_are_no_ops_and_failures_map() {
        let value = api()
            .call(
                "commands/execute",
                &args(json!({ "agentId": "s-1", "line": "hello" })),
            )
            .await
            .expect("no-op");
        assert_eq!(value, Value::Null);
        let error = api()
            .call(
                "commands/execute",
                &args(json!({ "agentId": "s-1", "line": "/missing" })),
            )
            .await
            .expect_err("missing");
        assert_eq!(error.code, "commands/not-found");
        let attachments = api()
            .call(
                "commands/execute",
                &args(json!({
                    "agentId": "s-1",
                    "line": "/compact",
                    "submittedAttachments": [{ "type": "file" }],
                })),
            )
            .await
            .expect_err("attachments");
        assert_eq!(attachments.code, "gateway/bad-request");
    }

    #[test]
    fn parses_command_lines() {
        assert_eq!(
            parse_command("/compact  keep  notes"),
            Some(("compact".to_owned(), "keep  notes".to_owned()))
        );
        assert_eq!(
            parse_command("  /help"),
            Some(("help".to_owned(), String::new()))
        );
        assert_eq!(parse_command("hello"), None);
        assert_eq!(parse_command("/"), None);
    }

    #[tokio::test]
    async fn an_unmounted_registry_is_unavailable() {
        let error = CommandsApi::unavailable()
            .call("commands/list", &args(json!({ "agentId": "s-1" })))
            .await
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
