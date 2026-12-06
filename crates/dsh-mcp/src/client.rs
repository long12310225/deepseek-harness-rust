//! MCP stdio client: initialize, capabilities, tool discovery, tool calls, and
//! resource operations.
//!
//! The client speaks newline-delimited JSON-RPC over a child process's stdio.
//! Every request is bounded by a deadline; a deadline or transport failure
//! kills the child and surfaces as [`McpError::Timeout`] or
//! [`McpError::Closed`], so a wedged server never hangs the caller.

use crate::config::{McpServerConfig, McpTransport};
use crate::error::McpError;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Protocol revision this client advertises.
///
/// The oracle SDK negotiates a newer revision when the server supports it. This
/// port keeps the revision the existing client spoke; servers that only
/// implement newer revisions are a deferred gap.
pub const CLIENT_PROTOCOL_VERSION: &str = "2024-11-05";

/// Default deadline for one non-tool request (discovery, resources, initialize).
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 60_000;

/// Upper bound on discovery pages; a cursor chain longer than this is invalid.
const MAX_LIST_PAGES: usize = 1_000;

/// Ambient environment names matching these markers are removed from a child.
const SCRUB_MARKERS: [&str; 4] = ["KEY", "PASSWORD", "SECRET", "TOKEN"];

/// Whether one ambient variable is scrubbed before a child is spawned.
///
/// Mirrors the oracle's `/KEY|PASSWORD|SECRET|TOKEN/i` rule plus every
/// `DSH_*` name.
#[must_use]
pub fn should_scrub_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    name.starts_with("DSH_") || SCRUB_MARKERS.iter().any(|marker| upper.contains(marker))
}

/// Remove scrubbed names from one environment map.
#[must_use]
pub fn scrub_env<I>(vars: I) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (String, String)>,
{
    vars.into_iter()
        .filter(|(name, _)| !should_scrub_env(name))
        .collect()
}

/// Build a child's environment: scrubbed ambient names with the configured
/// additions merged on top, so explicit overrides survive.
#[must_use]
pub fn child_env(extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = scrub_env(std::env::vars());
    for (name, value) in extra {
        env.insert(name.clone(), value.clone());
    }
    env
}

/// Capabilities advertised by the server's `initialize` result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerCapabilities {
    raw: Value,
}

impl ServerCapabilities {
    /// Wrap the raw `capabilities` object.
    #[must_use]
    pub fn from_value(raw: Value) -> Self {
        Self { raw }
    }

    /// The raw capabilities object.
    #[must_use]
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    /// Whether the server advertises `tools`.
    #[must_use]
    pub fn has_tools(&self) -> bool {
        self.raw.get("tools").is_some_and(|value| !value.is_null())
    }

    /// Whether the server advertises `resources`.
    #[must_use]
    pub fn has_resources(&self) -> bool {
        self.raw
            .get("resources")
            .is_some_and(|value| !value.is_null())
    }
}

/// Server identity reported by `initialize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    /// Server-reported name.
    pub name: String,
    /// Server-reported version.
    pub version: String,
}

/// One discovered tool as the server advertised it.
#[derive(Clone, Debug, PartialEq)]
pub struct McpToolInfo {
    /// Upstream name, sent unchanged on `tools/call`.
    pub name: String,
    /// Upstream model-facing description (`""` when absent).
    pub description: String,
    /// Upstream JSON input schema.
    pub input_schema: Value,
    /// Advertised structured output schema, when present.
    pub output_schema: Option<Value>,
    /// Whether the tool requires the unsupported task execution extension.
    pub task_required: bool,
}

/// A connected stdio MCP server.
pub struct McpClient {
    name: String,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    reader: Option<BufReader<ChildStdout>>,
    http: Option<crate::http::StreamableHttpTransport>,
    next_id: u64,
    closed: bool,
    protocol_version: String,
    capabilities: ServerCapabilities,
    server_info: Option<ServerInfo>,
    instructions: Option<String>,
}

impl McpClient {
    /// Spawn and initialize one server.
    ///
    /// The child environment starts from the scrubbed ambient environment and
    /// the configured `env` merges on top. The whole handshake is bounded by
    /// [`DEFAULT_REQUEST_TIMEOUT_MS`]; a caller that configured
    /// `startupTimeoutMs` wraps `connect` plus the initial `list_tools`.
    pub async fn connect(config: &McpServerConfig) -> Result<Self, McpError> {
        let (child, stdin, reader, http) = match &config.transport {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let mut command_builder = Command::new(command);
                command_builder
                    .args(args)
                    .env_clear()
                    .envs(child_env(env))
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true);
                if let Some(directory) = cwd {
                    command_builder.current_dir(directory);
                }
                let mut child = command_builder.spawn()?;
                let stdin = child.stdin.take().ok_or(McpError::Closed)?;
                let stdout = child.stdout.take().ok_or(McpError::Closed)?;
                (Some(child), Some(stdin), Some(BufReader::new(stdout)), None)
            }
            McpTransport::StreamableHttp { url, headers } => (
                None,
                None,
                None,
                Some(crate::http::StreamableHttpTransport::new(
                    url,
                    headers,
                    config.oauth.clone(),
                )?),
            ),
        };
        let mut client = Self {
            name: config.server_name.clone(),
            child,
            stdin,
            reader,
            http,
            next_id: 1,
            closed: false,
            protocol_version: CLIENT_PROTOCOL_VERSION.to_owned(),
            capabilities: ServerCapabilities::default(),
            server_info: None,
            instructions: None,
        };
        let initialized = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": CLIENT_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "deepseek-harness-rust",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
                DEFAULT_REQUEST_TIMEOUT_MS,
            )
            .await?;
        client.protocol_version = initialized
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(CLIENT_PROTOCOL_VERSION)
            .to_owned();
        client.capabilities = ServerCapabilities::from_value(
            initialized
                .get("capabilities")
                .cloned()
                .unwrap_or(Value::Null),
        );
        client.instructions = initialized
            .get("instructions")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned);
        client.server_info = initialized.get("serverInfo").and_then(|info| {
            Some(ServerInfo {
                name: info.get("name")?.as_str()?.to_owned(),
                version: info.get("version")?.as_str()?.to_owned(),
            })
        });
        if let Some(http) = &mut client.http {
            http.set_protocol_version(client.protocol_version.clone());
        }
        client
            .notify("notifications/initialized", json!({}))
            .await?;
        Ok(client)
    }

    /// Server namespace this client was configured under.
    #[must_use]
    pub fn server_name(&self) -> &str {
        &self.name
    }

    /// Negotiated protocol revision.
    #[must_use]
    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }

    /// Capabilities the server advertised.
    #[must_use]
    pub fn capabilities(&self) -> &ServerCapabilities {
        &self.capabilities
    }

    /// Server identity from `initialize`, when it reported one.
    #[must_use]
    pub fn server_info(&self) -> Option<&ServerInfo> {
        self.server_info.as_ref()
    }

    /// The raw instructions string from `initialize`, when nonblank.
    #[must_use]
    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    async fn write_message(&mut self, message: &Value) -> Result<(), McpError> {
        if let Some(http) = &mut self.http {
            if let Some(method) = message.get("method").and_then(Value::as_str) {
                return http
                    .notify(
                        method,
                        message.get("params").cloned().unwrap_or(Value::Null),
                        DEFAULT_REQUEST_TIMEOUT_MS,
                    )
                    .await;
            }
            return http.send(message, DEFAULT_REQUEST_TIMEOUT_MS).await;
        }
        let stdin = self.stdin.as_mut().ok_or(McpError::Closed)?;
        let mut line = message.to_string();
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| McpError::Wire(error.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|error| McpError::Wire(error.to_string()))
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    async fn answer_server_request(&mut self, id: &Value, method: &str) -> Result<(), McpError> {
        let response = if method == "ping" {
            json!({"jsonrpc": "2.0", "id": id, "result": {}})
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("method not found: {method}")},
            })
        };
        self.write_message(&response).await
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, McpError> {
        if self.closed {
            return Err(McpError::Closed);
        }
        let id = self.next_id;
        self.next_id += 1;
        if let Some(http) = &mut self.http {
            return http.request(id, method, params, timeout_ms).await;
        }
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut line = String::new();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                self.abort();
                return Err(McpError::Timeout);
            }
            line.clear();
            let reader = self.reader.as_mut().ok_or(McpError::Closed)?;
            let read = tokio::time::timeout(remaining, reader.read_line(&mut line)).await;
            match read {
                Err(_) => {
                    self.abort();
                    return Err(McpError::Timeout);
                }
                Ok(Err(error)) => {
                    self.abort();
                    return Err(McpError::Wire(error.to_string()));
                }
                Ok(Ok(0)) => {
                    self.abort();
                    return Err(McpError::Closed);
                }
                Ok(Ok(_)) => {}
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let message: Value = serde_json::from_str(trimmed)
                .map_err(|error| McpError::Wire(format!("invalid JSON-RPC line: {error}")))?;
            if message.get("method").is_some() {
                // A notification has no id; a server request is answered so the
                // peer never blocks waiting for us.
                if let Some(request_id) = message.get("id").cloned() {
                    let method = message
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    self.answer_server_request(&request_id, method).await?;
                }
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| error.to_string());
                return Err(McpError::Server {
                    code,
                    message: text,
                });
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn abort(&mut self) {
        self.closed = true;
        if let Some(child) = &mut self.child {
            let _ = child.start_kill();
        }
    }

    /// Discover every advertised tool, following the server's page cursors.
    ///
    /// A server without the `tools` capability connects with an empty tool set
    /// and receives no `tools/list` request.
    pub async fn list_tools(&mut self) -> Result<Vec<McpToolInfo>, McpError> {
        if !self.capabilities.has_tools() {
            return Ok(Vec::new());
        }
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = self
                .request("tools/list", params, DEFAULT_REQUEST_TIMEOUT_MS)
                .await?;
            let entries = page.get("tools").and_then(Value::as_array).ok_or_else(|| {
                McpError::InvalidResult("tools/list returned no tools array".to_owned())
            })?;
            for entry in entries {
                tools.push(parse_tool(entry)?);
            }
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                return Ok(tools);
            }
        }
        Err(McpError::InvalidResult(
            "tools/list returned too many pages".to_owned(),
        ))
    }

    /// Call one tool by its raw wire name.
    pub async fn call_tool(
        &mut self,
        name: &str,
        arguments: &Value,
        timeout_ms: u64,
    ) -> Result<Value, McpError> {
        self.request(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
            timeout_ms,
        )
        .await
    }

    /// List resources.
    ///
    /// Without a cursor every page is collected; an explicit cursor requests
    /// exactly that page and preserves its `nextCursor`. A server without the
    /// `resources` capability returns an empty page without a request.
    pub async fn list_resources(
        &mut self,
        cursor: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, McpError> {
        if !self.capabilities.has_resources() {
            return Ok(json!({"resources": []}));
        }
        match cursor {
            Some(cursor) => {
                self.request("resources/list", json!({"cursor": cursor}), timeout_ms)
                    .await
            }
            None => {
                self.aggregate("resources/list", "resources", timeout_ms)
                    .await
            }
        }
    }

    /// List parameterized resource URI templates.
    ///
    /// Follows the same cursor and capability rules as [`Self::list_resources`].
    pub async fn list_resource_templates(
        &mut self,
        cursor: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, McpError> {
        if !self.capabilities.has_resources() {
            return Ok(json!({"resourceTemplates": []}));
        }
        match cursor {
            Some(cursor) => {
                self.request(
                    "resources/templates/list",
                    json!({"cursor": cursor}),
                    timeout_ms,
                )
                .await
            }
            None => {
                self.aggregate("resources/templates/list", "resourceTemplates", timeout_ms)
                    .await
            }
        }
    }

    /// Read one resource by URI.
    pub async fn read_resource(&mut self, uri: &str, timeout_ms: u64) -> Result<Value, McpError> {
        self.request("resources/read", json!({"uri": uri}), timeout_ms)
            .await
    }

    async fn aggregate(
        &mut self,
        method: &str,
        key: &str,
        timeout_ms: u64,
    ) -> Result<Value, McpError> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = self.request(method, params, timeout_ms).await?;
            let entries = page.get(key).and_then(Value::as_array).ok_or_else(|| {
                McpError::InvalidResult(format!("{method} returned no {key} array"))
            })?;
            items.extend(entries.iter().cloned());
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                return Ok(json!({ key: items }));
            }
        }
        Err(McpError::InvalidResult(format!(
            "{method} returned too many pages"
        )))
    }

    /// Whether the child process is still running.
    ///
    /// A crashed stdio server is detected before a request is written, so the
    /// call reports the oracle's "server is disconnected" instead of a broken
    /// pipe.
    pub fn is_alive(&mut self) -> bool {
        if self.closed {
            return false;
        }
        match &mut self.child {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => self.http.is_some(),
        }
    }

    /// Close the child within `timeout_ms` and report whether closure was confirmed.
    pub async fn close_with_timeout(&mut self, timeout_ms: u64) -> bool {
        if self.closed {
            return true;
        }
        self.closed = true;
        let Some(child) = &mut self.child else {
            return true;
        };
        let _ = child.start_kill();
        matches!(
            tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()).await,
            Ok(Ok(_))
        )
    }

    /// Kill the child without waiting; used by synchronous teardown paths.
    pub fn kill_now(&mut self) {
        self.closed = true;
        if let Some(child) = &mut self.child {
            let _ = child.start_kill();
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.kill_now();
    }
}

fn parse_tool(entry: &Value) -> Result<McpToolInfo, McpError> {
    let name = entry
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            McpError::InvalidResult("tools/list returned a tool without a name".to_owned())
        })?
        .to_owned();
    let description = entry
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let input_schema = entry
        .get("inputSchema")
        .cloned()
        .ok_or_else(|| McpError::InvalidResult(format!("tool \"{name}\" has no inputSchema")))?;
    let output_schema = entry.get("outputSchema").cloned();
    let task_required = entry
        .get("execution")
        .and_then(|execution| execution.get("taskSupport"))
        .and_then(Value::as_str)
        == Some("required");
    Ok(McpToolInfo {
        name,
        description,
        input_schema,
        output_schema,
        task_required,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_secrets_and_host_names() {
        let vars = vec![
            ("API_KEY".to_owned(), "x".to_owned()),
            ("github_token".to_owned(), "y".to_owned()),
            ("DSH_HOME".to_owned(), "z".to_owned()),
            ("DbPassword".to_owned(), "p".to_owned()),
            ("CLIENT_SECRET".to_owned(), "s".to_owned()),
            ("PATH".to_owned(), "/bin".to_owned()),
            ("SystemRoot".to_owned(), "C:\\Windows".to_owned()),
        ];
        let scrubbed = scrub_env(vars);
        assert_eq!(
            scrubbed.keys().cloned().collect::<Vec<_>>(),
            vec!["PATH".to_owned(), "SystemRoot".to_owned()]
        );
    }

    #[test]
    fn configured_environment_survives_scrubbing() {
        let mut extra = BTreeMap::new();
        extra.insert("FIXTURE_TOKEN".to_owned(), "explicit".to_owned());
        let env = child_env(&extra);
        assert_eq!(
            env.get("FIXTURE_TOKEN").map(String::as_str),
            Some("explicit")
        );
        assert!(
            env.keys().any(|name| name.eq_ignore_ascii_case("PATH")),
            "the scrubbed parent environment keeps PATH"
        );
    }

    #[test]
    fn parses_capabilities() {
        let tools_only = ServerCapabilities::from_value(json!({"tools": {}}));
        assert!(tools_only.has_tools());
        assert!(!tools_only.has_resources());
        let resources_only = ServerCapabilities::from_value(json!({"resources": {}}));
        assert!(!resources_only.has_tools());
        assert!(resources_only.has_resources());
        let none = ServerCapabilities::from_value(json!({}));
        assert!(!none.has_tools() && !none.has_resources());
    }
}
